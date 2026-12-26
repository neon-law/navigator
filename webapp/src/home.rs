//! Brand home pages, company counsel, and lifetime estate planning.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{
    is_external_href, BrandFavicon, PracticeCard, PublicShell, SocialMeta, TestimonialCard,
    TestimonialSection, THEME_STYLESHEET_HREF,
};
use crate::lead_capture::{LeadCaptureContext, LeadCaptureCopy, LeadCaptureForm};
use crate::public_chrome::{PublicChrome, PublicFooter, PublicHeader};

pub use crate::components::PracticeMark;
mod company;
pub mod golden_gate;
pub mod signals;
#[cfg(feature = "server")]
mod sky_now;
pub use company::CompanyContent;
mod compliance;
pub use compliance::{
    fit, CloudContent, ComplianceContent, Fit, FitCheckContent, FitQuestion, FitResult,
    COMPLIANCE_HOME_ID,
};
mod daybridge;
pub use daybridge::DaybridgeContent;
mod estate;
pub use estate::EstateContent;
mod privacy;
pub use privacy::PrivacyContent;
mod sibling_practice;
#[cfg(all(test, feature = "server"))]
mod video_post_source_tests;
pub use sibling_practice::SiblingPractice;

/// The self-contained home stylesheet, hoisted alongside `theme.css`.
pub const HOME_STYLESHEET_HREF: &str = "/public/css/home.css";

/// One run of practice prose; `emphasis` renders it as `<strong>`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct CopyRun {
    pub text: String,
    pub emphasis: bool,
    /// Where this run links, if it links. `Some` renders an inline anchor
    /// instead of bare text, so a sentence can name another page of the site
    /// without breaking out of the paragraph.
    pub href: Option<String>,
}

/// The firm's engagements, in the firm's own words.
///
/// A heading and the paragraphs under it, drawn as a full-width band so the
/// heading shares the statement's left edge. Deliberately not a card or a
/// list of cards: the shape of the section is itself a claim about how many
/// offerings the reader is choosing between, and the page leads with one.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ServiceSection {
    pub heading: String,
    pub body: Vec<Vec<CopyRun>>,
}

/// One practice the home page points at, as a box at the foot of the page.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct PracticeLink {
    /// The mark the box opens on, drawn by the view and hidden from assistive
    /// technology: the heading under it already names the practice, so a screen
    /// reader announcing "balance scale" would only repeat it.
    pub mark: PracticeMark,
    pub heading: String,
    pub body: String,
    pub href: String,
    /// Optional identity mark for a parent-brand directory card.
    #[serde(default)]
    pub logo_href: String,
    /// Optional brand face for a parent-brand directory card.
    #[serde(default)]
    pub font_family: String,
    /// Optional primary colour for a parent-brand directory card.
    #[serde(default)]
    pub primary_color: String,
}

/// The decorative mark a provenance step opens on, drawn by the view and
/// hidden from assistive technology: the label beside it already names the
/// step.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum ProvenanceMark {
    /// The request a person sends: a document.
    #[default]
    Request,
    /// The licensed attorney's verification: a shield with a check.
    Attorney,
    /// The record uploaded to the chain: linked blocks.
    Chain,
}

/// One step of the flow a request follows, drawn as a node on a rail.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProvenanceStep {
    pub mark: ProvenanceMark,
    pub label: String,
    pub detail: String,
}

/// One row of the ledger illustration: a place a request went, and the record
/// that followed it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProvenanceLedgerRow {
    pub label: String,
    pub status: String,
}

/// How a request becomes a durable record: the flow, the ledger illustration
/// beside it, and the prose under both. Rendered only by a brand that keeps
/// such a record.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProvenanceSection {
    pub overline: String,
    pub heading: String,
    /// A second heading line set in the brand gradient; empty renders none.
    pub heading_accent: String,
    pub lead: String,
    pub steps: Vec<ProvenanceStep>,
    pub ledger_heading: String,
    pub ledger_caption: String,
    pub ledger: Vec<ProvenanceLedgerRow>,
    pub pillars: Vec<ProvenancePillar>,
    pub notes: Vec<Vec<CopyRun>>,
}

/// One tile under the flow: what the record is for.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProvenancePillar {
    pub heading: String,
    pub body: String,
}

/// The static home copy — resolved brand-safely at router-build time and
/// injected into the render context.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct HomeContent {
    /// The path this page is mounted at, for its canonical and `og:url`
    /// tags. Empty means the root, `/`; `/business` sets its own.
    #[serde(default)]
    pub path: String,
    /// A home surface composed from the shared marketing bands.
    #[serde(default)]
    pub marketing_page: Option<crate::marketing_page::PageContent>,
    #[serde(default)]
    pub service_bands: Vec<crate::marketing_page::Band>,
    #[serde(default)]
    pub service_query: String,
    pub head_title: String,
    pub meta_description: String,
    /// The `og:description` override; `None` previews `meta_description`.
    #[serde(default)]
    pub og_description: Option<String>,
    /// The question the page opens on. It is the page's one `<h1>` and the
    /// first thing a reader sees under the header: nothing sits above it.
    pub heading: String,
    /// A short line under the heading. Empty renders nothing.
    #[serde(default)]
    pub tagline: String,
    pub lead: String,
    pub contact_href: String,
    pub contact_label: String,
    /// The request brand's voice line, copied from the chrome at render so
    /// each hero dials the number of the brand that served it.
    #[serde(default)]
    pub phone: String,
    /// The heading over the home Lead form; empty keeps the shared default.
    #[serde(default)]
    pub lead_heading: String,
    /// What the visitor can expect after sending the Lead form.
    #[serde(default)]
    pub lead_intro: String,
    /// Optional public photograph with its resolved asset URL and accessible copy.
    #[serde(default)]
    pub photo: Option<HomePhoto>,
    #[serde(default)]
    pub signup: Option<SignupPromptCopy>,
    /// The one service, in prose. `None` leaves the page at the statement.
    pub service: Option<ServiceSection>,
    /// The heading over the practice boxes. Empty when there are no boxes.
    pub practices_heading: String,
    /// The other practices, as boxes at the foot of the page. Empty renders no
    /// section at all rather than an empty grid.
    pub practices: Vec<PracticeLink>,
    /// How a request becomes a record. `None` renders no section, so a brand
    /// that keeps no such record says nothing about one.
    #[serde(default)]
    pub provenance: Option<ProvenanceSection>,
    /// Company counsel presentation; absent for other house brands.
    #[serde(default)]
    pub company: Option<CompanyContent>,
    /// The firm's notice and sign-in, followed by any catalogued practice
    /// cards and the shared footer, without the marketing header.
    #[serde(default)]
    pub bare: Option<BareStatement>,
    /// The lifetime estate-planning offer, authored in the brand catalog.
    #[serde(default)]
    pub estate: Option<EstateContent>,
    /// The `DeleteYourData` pointer to Signals, authored in the brand catalog.
    #[serde(default)]
    pub privacy: Option<PrivacyContent>,
    #[serde(default)]
    pub signals: Option<signals::SignalsCopy>,
    /// The Daybridge divorce practice homepage.
    #[serde(default)]
    pub daybridge: Option<DaybridgeContent>,
    /// The flat-fee compliance-readiness homepage.
    #[serde(default)]
    pub compliance: Option<ComplianceContent>,
}

impl HomeContent {
    /// The mounted path: [`Self::path`], or `/` when unset.
    #[must_use]
    pub fn page_path(&self) -> &str {
        if self.path.is_empty() {
            "/"
        } else {
            &self.path
        }
    }

    /// Whether the hero leads with [`HeroCall`]: the brand publishes a number
    /// and the hero's own call to action does not already dial it.
    #[must_use]
    pub fn calls_first(&self) -> bool {
        !self.phone.is_empty() && !self.contact_href.starts_with("tel:")
    }

    /// The hero's own call to action yields the primary style to the call.
    #[must_use]
    pub fn cta_class(&self) -> &'static str {
        if self.calls_first() {
            "nav-btn nav-btn--secondary"
        } else {
            "nav-btn nav-btn--primary"
        }
    }
}

/// Shared account invitation copy supplied by the public catalog.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct SignupPromptCopy {
    pub title: String,
    pub body: String,
    pub action: String,
    pub notice: String,
}

/// The account invitation: an ordinary link to the signup page, in the flow
/// of the page rather than a timed dialog.
#[component]
fn SignupPrompt(copy: SignupPromptCopy) -> Element {
    rsx! {
        document::Stylesheet { href: "/public/css/signup-prompt.css" }
        section { id: "signup-prompt", class: "nav-theme signup-prompt", "aria-labelledby": "signup-prompt-title",
            h2 { id: "signup-prompt-title", "{copy.title}" }
            p { "{copy.body}" }
            a { class: "nav-btn nav-btn--primary", href: "/auth/signup", "{copy.action}" }
            p { class: "signup-prompt__notice", "{copy.notice}" }
        }
    }
}

#[component]
pub(super) fn HomePhotograph(photo: HomePhoto) -> Element {
    rsx! { figure { class: "home-photo",
        img { src: "{photo.src}", alt: "{photo.alt}", loading: "lazy", decoding: "async" }
        if !photo.caption.is_empty() { figcaption { "{photo.caption}" } }
    } }
}

/// Public home photo data resolved by the server and safe to pass to the browser.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct HomePhoto {
    pub src: String,
    pub alt: String,
    pub caption: String,
}

/// The firm's notice and sign-in. When [`HomeContent::bare`] is set, this
/// leads into any practice cards and the shared footer.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct BareStatement {
    pub heading: String,
    pub paragraph: String,
    /// A second sentence with one inline link — the existing client's way
    /// in. Empty renders no second sentence.
    pub sign_in: Vec<CopyRun>,
    /// Overrides the shared footer's wordmark for this bare page only. Empty
    /// leaves the footer naming the current brand, as everywhere else; a
    /// holding page for a house brand's own mark sets this to the firm's
    /// legal name, since the bare page otherwise carries no other mention of
    /// who actually renders it.
    #[serde(default)]
    pub footer_wordmark: String,
}

/// The [`HomeContent`] and any firm-owned lead copy injected into the render
/// context by the portal router. Only Neon supplies lead copy; sibling brands
/// receive `None` and therefore do not render this firm's lead modal.
#[derive(Clone, Default)]
pub struct InjectedHome {
    pub content: HomeContent,
    pub lead_capture: Option<LeadCaptureCopy>,
    /// The resolved house brand, carried across the server-function seam so
    /// public testimonials stay on the brand that published the matter.
    pub brand_key: String,
}

/// Everything the page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct HomePageView {
    pub chrome: PublicChrome,
    pub content: HomeContent,
    #[serde(default)]
    pub lead_capture: Option<LeadCaptureCopy>,
    #[serde(default)]
    pub lead_context: LeadCaptureContext,
    #[serde(default)]
    pub testimonials: Vec<TestimonialCard>,
    #[serde(default)]
    pub video_posts: Vec<HomeVideoPost>,
}

/// Resolve the chrome and the static home content.
#[server]
pub async fn home_page_view() -> Result<HomePageView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(home_page_data())).await
}

#[cfg(feature = "server")]
async fn home_page_data() -> Result<HomePageView, ServerFnError> {
    let mut injected =
        crate::public_chrome::copy_from_request_or_context(consume_context::<InjectedHome>).await;
    if !injected.content.service_bands.is_empty() {
        injected.content.service_query = crate::marketing_page::search_query().await;
    }
    if let Some(signals) = injected.content.signals.as_mut() {
        let query =
            dioxus_fullstack_core::FullstackContext::extract::<axum::extract::RawQuery, _>()
                .await
                .ok()
                .and_then(|axum::extract::RawQuery(query)| query)
                .unwrap_or_default();
        signals.scene = sky_now::scene().asked(&query);
    }
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let testimonials = if injected.content.daybridge.is_some() {
        Vec::new()
    } else {
        match store::testimonials::published_for_brand(
            &application_store,
            views::brand::BrandKey::content_key(&injected.brand_key),
            if injected.brand_key == "vesta" {
                None
            } else {
                Some(6)
            },
        )
        .await
        {
            Ok(rows) => rows.into_iter().map(home_testimonial_card).collect(),
            // Catalog copy is the home. A missing testimonial band must not
            // blank the page a share, crawler, or visitor opened.
            Err(_) => Vec::new(),
        }
    };
    let video_posts = if injected.content.estate.is_some() {
        let posts = store::posts::published_for_brand(
            &application_store,
            views::brand::BrandKey::content_key(&injected.brand_key),
            chrono::Utc::now(),
        )
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
        let publications = store::social_publications::for_posts(
            &application_store,
            &posts.iter().map(|post| post.id).collect::<Vec<_>>(),
        )
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
        posts
            .into_iter()
            .filter_map(|post| home_video_post_with_publications(post, &publications))
            .take(5)
            .collect()
    } else {
        Vec::new()
    };
    Ok(HomePageView {
        chrome: crate::public_chrome::firm_public_chrome_from_context().await,
        content: injected.content,
        lead_capture: injected.lead_capture,
        lead_context: crate::public_chrome::copy_from_request_or_context(
            consume_context::<LeadCaptureContext>,
        )
        .await,
        testimonials,
        video_posts,
    })
}

/// One published Post, with one video and its confirmed provider links.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct HomeVideoPost {
    pub post: crate::blog_index::BlogPostSummary,
    pub video_url: Option<String>,
    pub social_links: Vec<crate::blog_post::SocialLinkContent>,
}

#[cfg(feature = "server")]
fn home_video_post_with_publications(
    post: store::posts::Post,
    publications: &[store::social_publications::SocialPublication],
) -> Option<HomeVideoPost> {
    let video_url = post
        .video_asset
        .as_deref()
        .map(views::assets::bucket_asset_url);
    let social_links: Vec<_> = store::posts::public_social_links(&post, publications)
        .into_iter()
        .filter_map(|link| {
            let href = link.permalink;
            let label = match link.provider.as_str() {
                "facebook"
                    if video_url.is_some()
                        || href.contains("/reel/")
                        || href.contains("/videos/") =>
                {
                    "Facebook"
                }
                "tiktok" if video_url.is_some() || href.contains("/video/") => "TikTok",
                "instagram"
                    if video_url.is_some() || href.contains("/reel/") || href.contains("/p/") =>
                {
                    "Instagram"
                }
                "threads" if video_url.is_some() && href.contains("/post/") => "Threads",
                _ => return None,
            };
            Some(crate::blog_post::SocialLinkContent {
                label: label.into(),
                href,
            })
        })
        .collect();
    if video_url.is_none() && social_links.is_empty() {
        return None;
    }
    Some(HomeVideoPost {
        post: crate::blog_index::BlogPostSummary {
            slug: post.slug,
            date: post
                .publish_at
                .map_or_else(String::new, |at| at.format("%B %-d, %Y").to_string()),
            title: post.title,
            description: post.description,
        },
        video_url,
        social_links,
    })
}

/// Map a published store row onto the homepage card. Attribution is only the
/// client's chosen label; a blank choice publishes the quote without a name,
/// title, or profile image.
#[cfg(feature = "server")]
fn home_testimonial_card(
    testimonial: store::testimonials::PublishedTestimonial,
) -> TestimonialCard {
    TestimonialCard {
        quote: testimonial.quote,
        attribution: testimonial.attribution_label.unwrap_or_default(),
        detail: None,
        profile_image_url: None,
        product_label: None,
    }
}

/// The page's route entry.
#[component]
pub fn HomePageEntry() -> Element {
    crate::loaded_page(home_page_view, |view| {
        rsx! {
            HomePage {
                chrome: view.chrome,
                content: view.content,
                lead_capture: view.lead_capture,
                lead_context: view.lead_context,
                testimonials: view.testimonials,
                video_posts: view.video_posts,
            }
        }
    })
}

/// The pure home page. Prop-driven, so it server-renders and unit-tests without
/// a server future.
#[component]
pub fn HomePage(
    chrome: PublicChrome,
    content: HomeContent,
    #[props(default)] lead_capture: Option<LeadCaptureCopy>,
    #[props(default)] lead_context: LeadCaptureContext,
    #[props(default)] testimonials: Vec<TestimonialCard>,
    #[props(default)] video_posts: Vec<HomeVideoPost>,
) -> Element {
    let signup = content.signup.clone().filter(|_| {
        !chrome
            .utility
            .iter()
            .any(|link| link.href.starts_with("/app"))
    });
    rsx! {
        HomePageBody { chrome, content, lead_capture, lead_context, testimonials, video_posts }
        if let Some(copy) = signup { SignupPrompt { copy } }
    }
}

#[component]
fn HomePageBody(
    chrome: PublicChrome,
    content: HomeContent,
    #[props(default)] lead_capture: Option<LeadCaptureCopy>,
    #[props(default)] lead_context: LeadCaptureContext,
    #[props(default)] testimonials: Vec<TestimonialCard>,
    #[props(default)] video_posts: Vec<HomeVideoPost>,
) -> Element {
    let content = HomeContent {
        phone: chrome.firm_phone.clone(),
        ..content
    };
    if let Some(page) = content.marketing_page.clone() {
        return rsx! {
            crate::marketing_page::MarketingPage {
                chrome,
                content: page,
                lead_capture: lead_context,
                query: String::new(),
                path: content.page_path().to_string(),
                hero_phone: content.phone.clone(),
            }
        };
    }
    if let Some(bare) = content.bare.clone() {
        // The footer otherwise names this brand's own mark (`chrome.firm_name`);
        // a bare page that opts into `footer_wordmark` wants the footer under
        // it to name that instead, without disturbing any other chrome field.
        let footer_chrome = if bare.footer_wordmark.is_empty() {
            chrome.clone()
        } else {
            PublicChrome {
                firm_name: bare.footer_wordmark.clone(),
                ..chrome.clone()
            }
        };
        return rsx! {
            document::Title { "{content.head_title}" }
            document::Meta { name: "description", content: "{content.meta_description}" }
            SocialMeta {
                title: content.head_title.clone(),
                description: content.meta_description.clone(),
                og_description: content.og_description.clone(),
                site_name: chrome.brand_name.clone(),
                image: chrome.social_image.clone(),
                url: crate::components::canonical_url(&chrome.canonical_origin, content.page_path()),
            }
            BrandFavicon { logo_href: chrome.logo_href.clone() }
            // The base theme (background/text from tokens) and the resolved
            // brand's palette and typeface. Every other public page picks
            // these up from `PublicShell` and `PublicFooter`; this page
            // renders neither, so it hoists both itself.
            document::Stylesheet { href: THEME_STYLESHEET_HREF }
            document::Stylesheet { href: crate::brand_style::BRAND_STYLESHEET_HREF }
            document::Stylesheet { href: HOME_STYLESHEET_HREF }
            document::Stylesheet { href: "/public/css/vesta.css" }
            document::Stylesheet { href: "{chrome.tokens_href}" }
            // The theme root without `PublicShell`'s own marker: the holding
            // page is deliberately not a public marketing page (no header),
            // but the one shared footer under it
            // needs the theme's anchor and chip rules, which hang off this
            // class.
            div { class: "nav-theme",
                main { class: "holding-page",
                    if chrome.tokens_href == crate::brand_style::brand_tokens_href("guieb-shook") {
                        img {
                            class: "holding-page__logo",
                            src: "{chrome.logo_href}",
                            alt: "",
                            width: "718",
                            height: "418",
                        }
                    }
                    h1 { class: "holding-page__heading", "{bare.heading}" }
                    if !bare.paragraph.is_empty() {
                        p { class: "holding-page__paragraph", "{bare.paragraph}" }
                    }
                    if !bare.sign_in.is_empty() {
                        p { class: "holding-page__paragraph",
                            for run in bare.sign_in.iter() {
                                if let Some(href) = run.href.as_ref() {
                                    a { class: "holding-page__link", href: "{href}", "{run.text}" }
                                } else if run.emphasis {
                                    strong { "{run.text}" }
                                } else {
                                    "{run.text}"
                                }
                            }
                        }
                    }
                    if let Some(photo) = content.photo.clone() { HomePhotograph { photo } }
                    if !content.practices.is_empty() {
                        PracticeLinks {
                            heading: content.practices_heading.clone(),
                            practices: content.practices.clone(),
                        }
                    }
                    TestimonialSection {
                        heading: "Testimonials".to_string(),
                        lead: String::new(),
                        cards: testimonials,
                    }
                    if let Some(copy) = lead_capture {
                        HomeLeadSection {
                            copy,
                            context: lead_context,
                            heading: content.lead_heading.clone(),
                            intro: content.lead_intro.clone(),
                        }
                    }
                }
                // The same footer every other page of the firm's sites
                // carries — its office, its family of brands, its membership,
                // and the legal strip — so a reader on the holding host finds
                // the firm's address and the way to its other sites, and the
                // footer is one thing everywhere rather than everywhere but
                // here.
                PublicFooter { chrome: footer_chrome }
            }
        };
    }
    let header = rsx! {
        PublicHeader { chrome: chrome.clone() }
    };
    let footer = rsx! {
        PublicFooter { chrome: chrome.clone() }
    };
    rsx! {
        document::Title { "{content.head_title}" }
        document::Meta { name: "description", content: "{content.meta_description}" }
        SocialMeta {
            title: content.head_title.clone(),
            description: content.meta_description.clone(),
            og_description: content.og_description.clone(),
            site_name: chrome.brand_name.clone(),
            image: chrome.social_image.clone(),
            url: crate::components::canonical_url(&chrome.canonical_origin, content.page_path()),
        }
        document::Stylesheet { href: crate::brand_style::BRAND_STYLESHEET_HREF }
        document::Stylesheet { href: HOME_STYLESHEET_HREF }
        if content.estate.is_some() || content.daybridge.is_some() || !content.service_bands.is_empty() {
            document::Stylesheet { href: crate::marketing_page::MARKETING_STYLESHEET_HREF }
        }
        if content.estate.is_some() {
            document::Stylesheet { href: "/public/css/vesta.css" }
        }
        if content.privacy.is_some() {
            document::Stylesheet { href: "/public/css/privacy.css" }
        }
        if content.daybridge.is_some() {
            document::Stylesheet { href: "/public/css/daybridge.css" }
        }
        if content.compliance.is_some() {
            document::Stylesheet { href: "/public/css/cinch.css" }
        }
        if content.signals.is_some() {
            document::Stylesheet { href: "/public/css/signals.css" }
        }
        PublicShell { header, footer,
            if let Some(copy) = content.signals.clone() {
                signals::SignalsHome {
                    copy,
                    beta_form: lead_capture.clone().map(|lead| (lead, lead_context.clone())),
                }
            } else if let Some(company) = content.company.as_ref() {
                company::CompanyHome {
                    content: content.clone(),
                    company: company.clone(),
                    lead_capture_enabled: lead_capture.is_some(),
                }
                if let Some(photo) = content.photo.clone() { HomePhotograph { photo } }
                TestimonialSection {
                    heading: "Testimonials".to_string(),
                    lead: String::new(),
                    cards: testimonials,
                }
            } else if let Some(estate) = content.estate.as_ref() {
                estate::EstateHome {
                    content: content.clone(), estate: estate.clone(),
                    video_posts, testimonials,
                }
            } else if let Some(privacy) = content.privacy.as_ref() {
                privacy::PrivacyHome { content: content.clone(), privacy: privacy.clone() }
                TestimonialSection {
                    heading: "Testimonials".to_string(),
                    lead: String::new(),
                    cards: testimonials,
                }
            } else if let Some(daybridge) = content.daybridge.as_ref() {
                daybridge::DaybridgeHome {
                    content: content.clone(),
                    daybridge: daybridge.clone(),
                    signed_in: chrome.utility.iter().any(|link| link.href == "/auth/logout"),
                }
                if let Some(photo) = content.photo.clone() { HomePhotograph { photo } }
            } else if let Some(compliance) = content.compliance.as_ref() {
                compliance::ComplianceHome {
                    content: content.clone(),
                    compliance: compliance.clone(),
                    testimonials,
                }
            } else {
            // The page opens on the question. No photograph above it and no
            // glow behind it: the question is the page, so it is the first
            // thing under the header and set large enough to read as such.
            section {
                class: "home-statement",
                h1 { class: "home-statement__heading", "{content.heading}" }
                if !content.tagline.is_empty() {
                    p { class: "home-statement__tagline", "{content.tagline}" }
                }
                p { class: "home-statement__lead", "{content.lead}" }
                div { class: "home-statement__actions",
                    HeroCall { content: content.clone() }
                    a {
                        class: "{content.cta_class()} home-statement__cta",
                        href: "{content.contact_href}",
                        target: if is_external_href(&content.contact_href) { Some("_blank") } else { None },
                        rel: if is_external_href(&content.contact_href) { Some("noopener noreferrer") } else { None },
                        "{content.contact_label}"
                    }
                    if lead_capture.is_some() {
                        a {
                            class: "nav-btn nav-btn--secondary",
                            href: "#home-lead",
                            "Get in touch"
                        }
                    }
                }
            }
            if let Some(photo) = content.photo.clone() { HomePhotograph { photo } }
            if let Some(service) = content.service.as_ref() {
                ServiceProse { service: service.clone() }
            }
            if let Some(provenance) = content.provenance.as_ref() {
                ProvenanceBand { provenance: provenance.clone() }
            }
            TestimonialSection {
                heading: "What clients say".to_string(),
                lead: "Shared by clients who asked us to publish their experience.".to_string(),
                cards: testimonials,
            }
            if !content.practices.is_empty() {
                PracticeLinks {
                    heading: content.practices_heading.clone(),
                    practices: content.practices.clone(),
                }
            }
            if content.photo.is_some() {
                div { class: "home-booking",
                    a {
                        class: "nav-btn nav-btn--primary",
                        href: "{content.contact_href}",
                        "{content.contact_label}"
                    }
                }
            }
            }
            if !content.service_bands.is_empty() {
                crate::marketing_page::Bands {
                    items: content.service_bands.clone(),
                    query: content.service_query.clone(),
                    signed_in: chrome.utility.iter().any(|link| link.href == "/auth/logout"),
                    lead_context: lead_context.clone(),
                    lead_copy: lead_capture.clone().unwrap_or_default(),
                }
            }
            // Company, estate, Daybridge, and compliance homes link to the
            // brand's `/contact` form or booking page instead of repeating it.
            if let Some(copy) = lead_capture.filter(|_| {
                content.company.is_none()
                    && content.estate.is_none()
                    && content.daybridge.is_none()
                    && content.compliance.is_none()
                    && content.signals.is_none()
                    && content.privacy.is_none()
            }) {
                HomeLeadSection {
                    copy,
                    context: lead_context,
                    heading: content.lead_heading.clone(),
                    intro: content.lead_intro.clone(),
                }
            }
        }
    }
}

/// The hero's click-to-call action: the brand's own voice line, first among
/// the hero's actions. Renders nothing when the brand publishes no number or
/// when the hero's own call to action already dials it.
#[component]
pub(crate) fn HeroCall(content: HomeContent) -> Element {
    if !content.calls_first() {
        return rsx! {};
    }
    let tel = crate::components::site_footer::tel_href(&content.phone);
    rsx! {
        a { class: "nav-btn nav-btn--primary home-call", href: "{tel}", "Call {content.phone}" }
    }
}

/// An inline contact request for home layouts without a dedicated form.
#[component]
fn HomeLeadSection(
    copy: LeadCaptureCopy,
    context: LeadCaptureContext,
    #[props(default)] heading: String,
    #[props(default)] intro: String,
) -> Element {
    let heading = if heading.is_empty() {
        "Get in touch".to_string()
    } else {
        heading
    };
    rsx! {
        section { class: "nav-theme home-lead", id: "home-lead", "aria-labelledby": "home-lead-title",
            h2 { id: "home-lead-title", "{heading}" }
            if !intro.is_empty() {
                p { class: "home-lead__intro", "{intro}" }
            }
            LeadCaptureForm { copy, context }
        }
    }
}

/// The engagements section, in prose: a full-width band, not a card, so the
/// heading shares the statement's left edge.
///
/// A linked run renders as a **classless** `<a>`, and that is load-bearing
/// rather than incidental. `theme.css` gives every inline prose link its
/// non-colour cue through `.nav-theme :is(p, li) > a:not([class])` — keyed on
/// the absence of a class precisely so no new prose page has to be remembered
/// into an allow-list. A class here, even a decorative one, opts these links
/// out of that rule and leaves them distinguishable by colour alone, which is
/// the `link-in-text-block` violation axe reports — and did report, on this
/// page in the dark scheme, where the shared link stop is 1.50:1 against body
/// text. The class this replaces styled nothing observable: `.nav-theme a`
/// carries one type selector more, so it won both the colour and
/// `text-decoration: none`, leaving a declared thickness and offset shaping a
/// line that was never drawn.
#[component]
fn ServiceProse(service: ServiceSection) -> Element {
    rsx! {
        section { class: "home-service", "aria-labelledby": "home-service-heading",
            h2 { id: "home-service-heading", class: "home-service__heading", "{service.heading}" }
            for paragraph in service.body.iter() {
                p { class: "home-service__paragraph",
                    for run in paragraph.iter() {
                        if let Some(href) = run.href.as_ref() {
                            a { href: "{href}", "{run.text}" }
                        } else if run.emphasis {
                            strong { "{run.text}" }
                        } else {
                            "{run.text}"
                        }
                    }
                }
            }
        }
    }
}

/// How a request becomes a record: the flow on a rail, the ledger beside it,
/// and the notes under both.
///
/// The steps are an `<ol>` because their order is the claim — verification
/// comes before the record, never after. The ledger is an illustration, and
/// its caption says so in words; the bars inside it are decoration and stay
/// out of the accessibility tree. Every mark is stroked in `currentColor` so
/// one drawing serves both schemes.
#[component]
fn ProvenanceBand(provenance: ProvenanceSection) -> Element {
    rsx! {
        section {
            class: "neon-card home-provenance",
            "aria-labelledby": "home-provenance-heading",
            div { class: "home-provenance__glow", "aria-hidden": "true" }
            header { class: "home-provenance__header",
                p { class: "firm-eyebrow home-provenance__overline", "{provenance.overline}" }
                h2 { id: "home-provenance-heading", class: "home-provenance__heading",
                    "{provenance.heading}"
                    if !provenance.heading_accent.is_empty() {
                        " "
                        span { class: "home-provenance__heading-accent", "{provenance.heading_accent}" }
                    }
                }
                if !provenance.lead.is_empty() {
                    p { class: "home-provenance__lead", "{provenance.lead}" }
                }
            }
            div { class: "home-provenance__grid",
                if !provenance.steps.is_empty() {
                    ol { class: "home-provenance__steps",
                        for (index , step) in provenance.steps.iter().enumerate() {
                            li {
                                class: "home-provenance__step",
                                style: "--home-provenance-index: {index}",
                                ProvenanceMarkGlyph { mark: step.mark }
                                h3 { class: "home-provenance__step-label", "{step.label}" }
                                p { class: "home-provenance__step-detail", "{step.detail}" }
                            }
                        }
                    }
                }
                if !provenance.ledger.is_empty() {
                    figure {
                        class: "home-provenance__ledger",
                        "aria-labelledby": "home-provenance-ledger-heading",
                        figcaption { class: "home-provenance__ledger-caption",
                            h3 {
                                id: "home-provenance-ledger-heading",
                                class: "home-provenance__ledger-heading",
                                "{provenance.ledger_heading}"
                            }
                            if !provenance.ledger_caption.is_empty() {
                                p { class: "home-provenance__ledger-note", "{provenance.ledger_caption}" }
                            }
                        }
                        ol { class: "home-provenance__rows",
                            for (index , row) in provenance.ledger.iter().enumerate() {
                                li {
                                    class: "home-provenance__row",
                                    style: "--home-provenance-index: {index}",
                                    span { class: "home-provenance__row-label", "{row.label}" }
                                    span { class: "home-provenance__bar", "aria-hidden": "true" }
                                    span { class: "home-provenance__status", "{row.status}" }
                                }
                            }
                        }
                    }
                }
            }
            if !provenance.pillars.is_empty() {
                ul { class: "home-provenance__pillars",
                    for (index , pillar) in provenance.pillars.iter().enumerate() {
                        li {
                            class: "home-provenance__pillar",
                            style: "--home-provenance-index: {index}",
                            h3 { class: "home-provenance__pillar-heading", "{pillar.heading}" }
                            p { class: "home-provenance__pillar-body", "{pillar.body}" }
                        }
                    }
                }
            }
            if !provenance.notes.is_empty() {
                div { class: "home-provenance__notes",
                    for paragraph in provenance.notes.iter() {
                        p { class: "home-provenance__note",
                            for run in paragraph.iter() {
                                if let Some(href) = run.href.as_ref() {
                                    a { href: "{href}", "{run.text}" }
                                } else if run.emphasis {
                                    strong { "{run.text}" }
                                } else {
                                    "{run.text}"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Draw one provenance mark, stroked in `currentColor` and hidden from
/// assistive technology.
#[component]
fn ProvenanceMarkGlyph(mark: ProvenanceMark) -> Element {
    let class = match mark {
        ProvenanceMark::Request => "home-provenance__mark home-provenance__mark--request",
        ProvenanceMark::Attorney => "home-provenance__mark home-provenance__mark--attorney",
        ProvenanceMark::Chain => "home-provenance__mark home-provenance__mark--chain",
    };
    rsx! {
        span { class: "{class}",
            svg {
                class: "home-provenance__glyph",
                xmlns: "http://www.w3.org/2000/svg",
                view_box: "0 0 24 24",
                fill: "none",
                stroke: "currentColor",
                "stroke-width": "1.5",
                "stroke-linecap": "round",
                "stroke-linejoin": "round",
                "aria-hidden": "true",
                "focusable": "false",
                match mark {
                    ProvenanceMark::Request => rsx! {
                        path { d: "M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9Z" }
                        path { d: "M14 3v6h6" }
                        path { d: "M8 13h8" }
                        path { d: "M8 17h5" }
                    },
                    ProvenanceMark::Attorney => rsx! {
                        path { d: "M12 3 4 6v6c0 4.4 3.4 8.1 8 9 4.6-.9 8-4.6 8-9V6Z" }
                        path { d: "m9 12 2 2 4-4" }
                    },
                    ProvenanceMark::Chain => rsx! {
                        rect { x: "3", y: "9", width: "6", height: "6", rx: "1" }
                        rect { x: "15", y: "9", width: "6", height: "6", rx: "1" }
                        path { d: "M9 12h6" }
                        path { d: "M12 9v-4" }
                        path { d: "M12 15v4" }
                    },
                }
            }
        }
    }
}

/// The practices, as boxes at the foot of the page.
///
/// The whole box is the link. The section labels itself so the boxes are not
/// unlabelled regions between the prose and the footer.
#[component]
fn PracticeLinks(heading: String, practices: Vec<PracticeLink>) -> Element {
    rsx! {
        section { class: "home-practices", "aria-labelledby": "home-practices-heading",
            h2 { id: "home-practices-heading", class: "home-practices__heading", "{heading}" }
            div { class: "home-practices__grid",
                for (index , practice) in practices.iter().enumerate() {
                    PracticeCard {
                        mark: practice.mark,
                        heading: practice.heading.clone(),
                        body: practice.body.clone(),
                        href: practice.href.clone(),
                        logo_href: practice.logo_href.clone(),
                        font_family: practice.font_family.clone(),
                        primary_color: practice.primary_color.clone(),
                        heading_id: format!("home-practice-heading-{index}"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_in_visitors_are_not_prompted_to_create_an_account() {
        fn page() -> Element {
            rsx! { HomePage {
                chrome: PublicChrome { utility: vec![crate::public_chrome::ChromeNavLink { label: "Portal".into(), href: "/app".into() }], ..Default::default() },
                content: HomeContent { signup: Some(SignupPromptCopy { title: "Create your account".into(), ..Default::default() }), ..Default::default() },
            } }
        }
        let mut dom = VirtualDom::new(page);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(!html.contains("id=\"signup-prompt\""));
    }

    #[test]
    fn public_home_photo_has_alt_text_and_a_caption() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        photo: Some(HomePhoto {
                            src: "/public/img/example.jpg".into(),
                            alt: "A community gathering".into(),
                            caption: "A life together.".into(),
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);
        assert!(out.contains(r#"src="/public/img/example.jpg""#));
        assert!(out.contains(r#"alt="A community gathering""#));
        assert!(out.contains("<figcaption>A life together.</figcaption>"));
        assert!(!statement_only_html().contains("home-photo"));
    }

    /// The estate home shows the Brand's posts, so posts that cannot be read are an error.
    #[cfg(feature = "server")]
    #[tokio::test]
    async fn an_estate_home_needs_its_posts_and_their_publications() {
        use crate::workspace_agenda::server_harness::serve_with;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let read = || {
                let injected = InjectedHome {
                    content: HomeContent {
                        estate: Some(estate::EstateContent::default()),
                        ..HomeContent::default()
                    },
                    brand_key: views::brand::BrandKey::Vesta.as_str().into(),
                    ..InjectedHome::default()
                };
                let visitor = crate::people::ViewerRole::Client;
                serve_with(injected, visitor, None, "", db.clone(), async {
                    provide_context(LeadCaptureContext::default());
                    home_page_view().await
                })
            };
            assert!(read().await.unwrap().video_posts.is_empty());
            sqlx::query(
                "INSERT INTO post (brand_key, slug, title, description, body_html, status) \
                 VALUES ('vesta', 'synthetic-post', 'Synthetic', '', '', 'published')",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            for table in ["post", "social_publication"] {
                store::test_support::hide_table(&pg, table).await;
                assert!(read().await.is_err(), "{table}");
                store::test_support::restore_table(&pg, table).await;
            }
        })
        .await;
    }

    /// A Signals home takes over the page and collects beta sign-ups with the site's own lead form.
    #[test]
    fn a_signals_home_carries_its_stylesheet_and_the_beta_form() {
        fn app() -> Element {
            let signals =
                serde_yaml::from_str(include_str!("../../neon/locales/en/signals/home.yaml"))
                    .expect("Signals catalog");
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent { signals: Some(signals), ..HomeContent::default() },
                    lead_capture: Some(LeadCaptureCopy::default()),
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(
            html.contains(r#"id="signals-home""#) && html.contains(r#"id="beta""#),
            "{html}"
        );
    }

    fn testimonial_html() -> String {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent::default(),
                    testimonials: vec![TestimonialCard {
                        quote: "The firm made a hard problem manageable.".into(),
                        attribution: "Synthetic Client".into(),
                        detail: Some("Founder".into()),
                        profile_image_url: None,
                        product_label: Some("Synthetic matter".into()),
                    }],
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn html() -> String {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        signup: None,
                        path: String::new(),
                        marketing_page: None,
                        head_title: "Home".to_string(),
                        meta_description: "AI enablement for law firms.".to_string(),
                        og_description: None,
                        tagline: String::new(),
                        heading: "AI enablement for law firms".to_string(),
                        lead: "Our clients are law firms.".to_string(),
                        contact_href: "mailto:contact@neonlaw.com".to_string(),
                        contact_label: "Contact us".to_string(),
                        phone: String::new(),
                        lead_heading: String::new(),
                        lead_intro: String::new(),
                        practices_heading: "The rest of what we do".to_string(),
                        practices: vec![PracticeLink {
                            mark: PracticeMark::Scales,
                            heading: "Litigation".to_string(),
                            body: "We try cases on both sides of the v.".to_string(),
                            href: "/disputes".to_string(),
                            logo_href: String::new(),
                            font_family: String::new(),
                            primary_color: String::new(),
                        }],
                        service: Some(ServiceSection {
                            heading: "What we do".to_string(),
                            body: vec![
                                vec![
                                    CopyRun {
                                        text: "AI reaches the matter ".to_string(),
                                        emphasis: false,
                                        href: None,
                                    },
                                    CopyRun {
                                        text: "through the law firm".to_string(),
                                        emphasis: true,
                                        href: None,
                                    },
                                ],
                                vec![CopyRun {
                                    text: "we deploy ".to_string(),
                                    emphasis: false,
                                    href: None,
                                }, CopyRun {
                                    text: "Neon Law Navigator".to_string(),
                                    emphasis: false,
                                    href: Some("/".to_string()),
                                }],
                            ],
                        }),
                        provenance: None,
                        photo: None,
                        privacy: None,
                        daybridge: None,
                        company: None,
                        bare: None,
                        estate: None,
                        ..Default::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn renders_the_practice_statement_and_contact_cta() {
        let out = html();
        assert!(
            out.contains("AI enablement for law firms"),
            "the practice statement: {out}"
        );
        assert!(out.contains("Our clients are law firms."), "lead");
        assert!(
            out.contains(r#"href="mailto:contact@neonlaw.com""#),
            "CTA links to the firm inbox"
        );
        assert!(out.contains("Contact us"), "CTA label");
    }

    fn lead_copy() -> LeadCaptureCopy {
        LeadCaptureCopy {
            consent_sentence: "By sending this, you agree that Neon Law may email you about this inquiry. Sending it does not make you a client, and nothing on this page is legal advice. See our Privacy Policy.".to_string(),
            phone_helper: "Optional. Message frequency varies. Message and data rates may apply. Reply STOP to opt out or HELP for help. Our Privacy Policy and texting terms explain how we text and what we keep.".to_string(),
            sms_label: "Yes, Neon Law may send me text messages about this inquiry at this number, including automated texts. Texting is not a condition of hiring the firm.".to_string(),
            call_label: "Yes, Neon Law may call me at this number about this inquiry.".to_string(),
        }
    }

    #[test]
    fn company_home_links_to_the_contact_form_without_a_dialog_or_script() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        contact_label: "Book Consultation".to_string(),
                        company: Some(CompanyContent::default()),
                        ..HomeContent::default()
                    },
                    lead_capture: Some(lead_copy()),
                    lead_context: LeadCaptureContext {
                        csrf_token: "home-csrf".to_string(),
                        source_path: "/".to_string(),
                        ..LeadCaptureContext::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);

        assert!(out.contains("Book Consultation"), "primary CTA: {out}");
        assert!(out.contains(r#"href="/contact""#), "contact link: {out}");
        assert!(!out.contains("<dialog"), "no dialog: {out}");
        assert!(
            !out.contains(r#"action="/leads""#),
            "the form lives on /contact: {out}"
        );
        assert!(!out.contains("/public/js/"), "no handwritten script: {out}");
    }

    #[test]
    fn signup_prompt_is_an_ordinary_link_in_the_page() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        signup: Some(SignupPromptCopy {
                            title: "Create your account".into(),
                            action: "Create an account".into(),
                            ..Default::default()
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);

        assert!(out.contains(r#"href="/auth/signup""#), "{out}");
        assert!(out.contains("Create an account"), "{out}");
        assert!(!out.contains("<dialog"), "{out}");
        assert!(!out.contains("/public/js/"), "{out}");
    }

    #[test]
    fn renders_home_testimonials_when_the_store_returns_published_rows() {
        let out = testimonial_html();
        assert!(out.contains("testimonial-section"), "{out}");
        assert!(
            out.contains("The firm made a hard problem manageable."),
            "{out}"
        );
        assert!(out.contains("Synthetic Client"), "{out}");
    }

    #[test]
    fn blank_public_attribution_omits_the_byline() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent::default(),
                    testimonials: vec![TestimonialCard {
                        quote: "The quote stands alone.".into(),
                        attribution: String::new(),
                        detail: None,
                        profile_image_url: None,
                        product_label: None,
                    }],
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);
        assert!(out.contains("The quote stands alone."), "{out}");
        assert!(!out.contains("testimonial-card__name"), "{out}");
        assert!(!out.contains("testimonial-card__avatar"), "{out}");
    }

    /// The page opens on the question, and nothing sits above it. A skyline
    /// photograph used to lead the page; it said nothing a reader came for and
    /// pushed the question toward the fold. The one `<h1>` is the question,
    /// and it is the first thing inside the shell's `<main>`.
    #[test]
    fn the_page_opens_on_the_question_with_no_photograph_above_it() {
        let out = html();
        assert_eq!(out.matches("<h1").count(), 1, "one h1: {out}");
        assert!(
            out.contains(r#"<h1 class="home-statement__heading""#),
            "the h1 is the question: {out}"
        );
        for gone in ["<picture", "<img", "home-hero"] {
            assert!(!out.contains(gone), "{gone} is gone: {out}");
        }
        let main = out.find("<main").expect("the shell's main");
        let statement = out
            .find(r#"<section class="home-statement""#)
            .expect("the statement");
        let between = &out[main..statement];
        assert!(
            !between.contains("<section") && !between.contains("<div"),
            "nothing renders between the shell and the question: {between}"
        );
    }

    /// The page renders one offering, in prose, under one `<h2>`.
    ///
    /// The shape is the claim: a grid of cards tells a reader there are several
    /// things to choose between, and the firm does one thing. The engagements
    /// copy sits in a full-width band so its heading shares the statement's
    /// left edge; a card around that prose is what this guards against.
    #[test]
    fn the_service_is_one_prose_section_and_not_a_grid_of_cards() {
        let out = html();
        assert!(out.contains("What we do"), "the section heading: {out}");
        assert_eq!(
            out.matches(r#"class="home-service""#).count(),
            1,
            "exactly one engagements band: {out}"
        );
        assert!(
            !out.contains(r#"class="neon-card home-service""#),
            "the engagements section is a band, not a card: {out}"
        );
        assert_eq!(
            out.matches("<h2").count(),
            2,
            "one h2 for the prose, one for the boxes: {out}"
        );
        assert!(
            out.contains(r#"aria-labelledby="home-service-heading""#),
            "the section is labelled by its own heading: {out}"
        );
        // Matched on the full class attribute, not the bare word: the practice
        // boxes at the foot of the page use `home-practice__heading`, which
        // contains the retired card's class name as a substring. A loose match
        // here would fail on markup that is correct.
        for gone in [
            r#"class="practice-grid""#,
            r#"class="practice__heading""#,
            r#"class="litigation__heading""#,
            r#"class="firm-chip""#,
        ] {
            assert!(!out.contains(gone), "{gone} must not render: {out}");
        }
        let statement = out.find("home-statement").expect("the statement");
        let service = out.find("home-service").expect("the service section");
        assert!(statement < service, "the statement leads: {out}");
    }

    #[test]
    fn service_prose_emphasises_the_phrases_the_firm_sets_in_bold() {
        let out = html();
        assert!(
            out.contains("<strong>through the law firm</strong>"),
            "the emphasised phrase is bold: {out}"
        );
        assert!(
            !out.contains("<strong>AI reaches the matter"),
            "the plain run stays plain: {out}"
        );
    }

    /// A linking run renders as an inline anchor rather than breaking the
    /// paragraph.
    ///
    /// The copy names Navigator mid-sentence and links its page, which is what
    /// `CopyRun::href` exists for. Without it the only way to link from this
    /// section would be a separate call-to-action under the prose, which is a
    /// different thing on the page than a word in a sentence.
    #[test]
    fn a_linking_run_renders_as_an_inline_anchor() {
        let out = html();
        assert!(
            out.contains(r#"<a href="/">"#),
            "the linking run is an anchor: {out}"
        );
        assert!(
            out.contains("Neon Law Navigator</a>"),
            "the anchor carries the run's text: {out}"
        );
    }

    /// Every link inside a prose paragraph on this page carries no class.
    ///
    /// `theme.css` cues inline prose links through
    /// `.nav-theme :is(p, li) > a:not([class])`, so a class on one of these
    /// anchors — even a decorative one — opts it out of the WCAG 1.4.1
    /// underline and leaves colour as the only signal that the run leaves the
    /// page. That is axe's `link-in-text-block`, and it is how this page failed
    /// the public accessibility gate on the 26.9.10 release in the dark scheme,
    /// where the shared link stop is 1.50:1 against body text.
    ///
    /// Scoped to the paragraphs rather than the whole document: the page's
    /// *controls* are anchors too — the statement's filled call to action, each
    /// practice card — and those carry the class that styles them and bring
    /// their own affordance. A run inside a sentence has neither.
    ///
    /// The gate that caught it needs a live KIND cluster and a browser; this
    /// reads the rendered markup, so the regression is caught in the ordinary
    /// workspace run.
    #[test]
    fn a_link_inside_a_prose_paragraph_carries_no_class() {
        let out = html();
        let mut linked = 0;
        for class in ["home-service__paragraph", "home-provenance__note"] {
            for chunk in out.split(&format!(r#"class="{class}""#)).skip(1) {
                let paragraph = chunk.split_once("</p>").map_or(chunk, |(head, _)| head);
                assert!(
                    !paragraph.contains("<a class="),
                    "a link inside `.{class}` must carry no class, or it opts \
                     out of the WCAG 1.4.1 underline rule: {paragraph}"
                );
                linked += paragraph.matches("<a href=").count();
            }
        }
        assert!(
            linked > 0,
            "the fixture must still link from inside a sentence, or the \
             assertion above passes on prose that has no link to check: {out}"
        );
    }

    /// The access-to-justice line came off the page.
    ///
    /// It closed the section as a separate ruled-off paragraph, and it is gone
    /// deliberately rather than by an edit that lost it. This is what keeps the
    /// markup that framed it from coming back empty.
    #[test]
    fn the_section_carries_no_commitment_line() {
        let out = html();
        assert!(
            !out.contains("home-service__commitment"),
            "no commitment paragraph renders: {out}"
        );
        assert!(
            !out.contains("committed to using AI to improve access to justice"),
            "the retired commitment line is gone: {out}"
        );
    }

    #[test]
    fn the_service_section_stays_out_of_the_markup_when_there_is_none() {
        let out = statement_only_html();
        assert!(!out.contains("home-service"), "no empty section: {out}");
        assert!(!out.contains("neon-card"), "no empty card: {out}");
    }

    #[test]
    fn guieb_holding_page_displays_its_logo_above_the_heading() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome {
                        tokens_href: crate::brand_style::brand_tokens_href("guieb-shook"),
                        logo_href: "/assets/brand/guieb-shook/logo.svg".to_string(),
                        ..PublicChrome::default()
                    },
                    content: HomeContent {
                        bare: Some(BareStatement {
                            heading: "Guieb & Shook".to_string(),
                            ..BareStatement::default()
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);
        let logo = out.find("holding-page__logo").expect("visible logo");
        let heading = out.find("holding-page__heading").expect("heading");
        assert!(logo < heading);
        assert!(out.contains(r#"src="/assets/brand/guieb-shook/logo.svg""#));
        assert!(!out.contains("<header"));
    }

    #[test]
    fn a_tagline_sits_between_the_heading_and_the_lead() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        heading: "Guieb & Shook P.C.".to_string(),
                        tagline: "East Coast rigor, West Coast Vibes.".to_string(),
                        lead: "An American law firm.".to_string(),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);
        let heading = out.find("home-statement__heading").expect("heading");
        let tagline = out
            .find(r#"<p class="home-statement__tagline">East Coast rigor, West Coast Vibes.</p>"#)
            .expect("tagline");
        let lead = out.find("home-statement__lead").expect("lead");
        assert!(heading < tagline && tagline < lead, "{out}");
    }

    #[test]
    fn a_bare_emphasised_run_renders_as_strong_markup() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        head_title: "Holding page".to_string(),
                        meta_description: "A holding page.".to_string(),
                        bare: Some(BareStatement {
                            heading: "Holding page".to_string(),
                            paragraph: "A statement.".to_string(),
                            sign_in: vec![CopyRun {
                                text: "Existing client".to_string(),
                                emphasis: true,
                                href: None,
                            }],
                            ..BareStatement::default()
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);

        assert!(
            out.contains("<strong>Existing client</strong>"),
            "a bare emphasised run is strong: {out}"
        );
    }

    /// A bare holding page carries the one shared footer under its statement
    /// — with the firm's identity and legal strip — and no header, so a
    /// reader on the holding host finds the firm's address and its other
    /// sites the same way they would on any other page.
    #[test]
    fn a_bare_page_carries_the_shared_footer_and_no_header() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome {
                        legal_entity: "Guieb & Shook P.C.".to_string(),
                        disclaimer: "Attorney advertisement.".to_string(),
                        copyright_year: 2026,
                        ..PublicChrome::default()
                    },
                    content: HomeContent {
                        head_title: "Holding page".to_string(),
                        meta_description: "A holding page.".to_string(),
                        bare: Some(BareStatement {
                            heading: "Holding page".to_string(),
                            paragraph: "A statement.".to_string(),
                            sign_in: Vec::new(),
                            ..BareStatement::default()
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);

        let statement = out.find(r#"class="holding-page""#).expect("the statement");
        let footer = out
            .find(r#"role="contentinfo""#)
            .expect("the shared footer");
        assert!(statement < footer, "statement, then footer: {out}");
        assert!(out.contains("© 2026 Guieb &#38; Shook P.C."), "{out}");
        assert!(!out.contains(r#"class="site-header""#), "no header: {out}");
        assert!(
            !out.contains(crate::components::PUBLIC_SHELL_MARKER),
            "not a public shell page (no chat widget): {out}"
        );
    }

    #[test]
    fn an_empty_bare_statement_keeps_a_single_accessible_heading() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        head_title: "Coming Soon".to_string(),
                        meta_description: "Coming Soon".to_string(),
                        bare: Some(BareStatement {
                            heading: "Coming Soon".to_string(),
                            paragraph: String::new(),
                            sign_in: Vec::new(),
                            ..BareStatement::default()
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let out = dioxus_ssr::render(&dom);

        assert_eq!(out.matches("<h1").count(), 1, "one page heading: {out}");
        assert!(
            out.contains(r#"<h1 class="holding-page__heading">Coming Soon</h1>"#),
            "the heading has an accessible name: {out}"
        );
        assert!(
            !out.contains("holding-page__paragraph"),
            "empty copy does not create an empty paragraph: {out}"
        );
    }

    /// The boxes at the foot of the page point at the practice pages.
    ///
    /// The whole box is the link. It used to end in a "The litigation practice"
    /// label and the box was inert; with the label gone the box has to carry the
    /// link itself, or the practices would be named on the page with no way to
    /// reach them.
    ///
    /// The anchor names itself by its heading rather than by its contents. A
    /// link whose accessible name is the heading *and* the sentence is read out
    /// in full before a reader learns where it goes.
    #[test]
    fn each_practice_box_is_itself_the_link() {
        let out = html();
        assert!(out.contains("home-practices"), "the section renders: {out}");
        assert!(
            out.contains(r#"aria-labelledby="home-practices-heading""#),
            "the section labels itself: {out}"
        );
        assert!(
            out.contains(r#"<a class="neon-card home-practice" href="/disputes""#),
            "the box is the anchor: {out}"
        );
        assert!(
            out.contains(r#"aria-labelledby="home-practice-heading-0""#),
            "the anchor is named by its heading: {out}"
        );
        assert!(
            out.contains(r#"<h3 id="home-practice-heading-0""#),
            "each box heading carries its own id: {out}"
        );
        // Boxes, not an enumeration: no `<ul>`/`<li>` around them.
        assert!(
            !out.contains("<ul class=\"home-practices__grid\""),
            "the boxes are not a list: {out}"
        );
        // The retired "read more" labels. Each was a second thing to click in a
        // box that is now entirely clickable.
        for retired in [
            "The litigation practice",
            "The fractional GC practice",
            "The legal services schedule",
            "home-practice__link",
        ] {
            assert!(!out.contains(retired), "{retired} must not render: {out}");
        }
        // The mark is decorative — the heading beside it names the practice, so
        // a screen reader must not read the glyph out as well, and it stays out
        // of the tab order.
        assert!(
            out.contains(r#"class="home-practice__mark""#),
            "the mark renders: {out}"
        );
        assert!(
            out.contains(r#"aria-hidden="true""#) && out.contains(r#"focusable="false""#),
            "the mark is hidden from assistive technology: {out}"
        );
        // Stroked in `currentColor`, which is what lets it be white on the dark
        // theme — a colour emoji could not be recoloured at all.
        assert!(
            out.contains(r#"stroke="currentColor""#),
            "the mark takes the card's colour: {out}"
        );
        assert!(
            out.contains("M12 3v18"),
            "the litigation box carries the scales' beam: {out}"
        );
    }

    /// The boxes take their heading from the content rather than the view.
    ///
    /// The boxes carry the fractional CTO engagement beside the two legal
    /// practices, so a literal "Our legal practice" in the markup would be
    /// untrue. The heading is copy, so it lives with the rest of the copy.
    #[test]
    fn the_practice_boxes_take_their_heading_from_the_content() {
        let out = html();
        assert!(
            out.contains("The rest of what we do"),
            "the injected heading renders: {out}"
        );
        assert!(
            !out.contains("Our legal practice"),
            "the hard-coded heading is gone: {out}"
        );
    }

    #[test]
    fn the_practice_boxes_stay_out_of_the_markup_when_there_are_none() {
        let out = statement_only_html();
        assert!(!out.contains("home-practices"), "no empty section: {out}");
    }

    /// The boxes sit at the foot of the page, under the engagements prose.
    ///
    /// Order is the claim: the page leads with one offering, and these say the
    /// firm practices law too. Above the prose they would read as the page
    /// offering four things.
    #[test]
    fn the_practice_boxes_sit_under_the_engagements_prose() {
        let out = html();
        let service = out.find("home-service").expect("the engagements section");
        let practices = out.find("home-practices").expect("the practice boxes");
        assert!(service < practices, "prose then boxes: {out}");
    }

    #[test]
    fn the_statement_carries_no_glow_behind_it() {
        // The wash bled past the hero photograph's edge into the page margin,
        // which reads as a rendering fault. This pins that the glow does not
        // come back with the next copy edit.
        let out = html();
        assert!(
            !out.contains("firm-glow"),
            "no glow on the home page: {out}"
        );
    }

    #[test]
    fn wraps_the_page_in_the_public_shell_chrome() {
        let out = html();
        assert!(out.contains("site-header"), "header chrome: {out}");
        assert!(out.contains("site-footer__legal"), "footer chrome");
    }

    /// The provenance section: an ordered flow, a labelled ledger figure, and
    /// the notes under both. The steps are an `<ol>` because their order is
    /// the claim; the bars are decoration and stay out of the accessibility
    /// tree; the glyphs are stroked in `currentColor` and hidden.
    #[test]
    fn the_provenance_section_renders_an_ordered_flow_a_ledger_figure_and_notes() {
        let out = provenance_html();
        assert!(
            out.contains(r#"class="neon-card home-provenance""#),
            "the section is one card: {out}"
        );
        assert!(
            out.contains(r#"aria-labelledby="home-provenance-heading""#)
                && out.contains(r#"<h2 id="home-provenance-heading""#),
            "the section is labelled by its own heading: {out}"
        );
        assert!(
            out.contains(r#"<ol class="home-provenance__steps""#),
            "the flow is ordered: {out}"
        );
        assert_eq!(
            out.matches(r#"class="home-provenance__step""#).count(),
            3,
            "three steps: {out}"
        );
        assert!(
            out.contains(r#"style="--home-provenance-index: 2""#),
            "each step carries its index for the stagger: {out}"
        );
        for glyph in ["mark--request", "mark--attorney", "mark--chain"] {
            assert!(out.contains(glyph), "{glyph} renders: {out}");
        }
        assert!(
            out.contains(r#"stroke="currentColor""#) && out.contains(r#"focusable="false""#),
            "the glyphs take the text colour and hide from assistive technology: {out}"
        );
        assert!(
            out.contains(r#"<figure class="home-provenance__ledger" aria-labelledby="home-provenance-ledger-heading""#)
                && out.contains(r#"<h3 id="home-provenance-ledger-heading""#),
            "the ledger is a figure named by its heading: {out}"
        );
        assert!(
            out.contains("An illustration, not a count."),
            "the caption says what the ledger is: {out}"
        );
        assert!(
            out.contains(r#"<span class="home-provenance__bar" aria-hidden="true">"#),
            "the bars are decoration: {out}"
        );
        assert!(out.contains(">Attested<"), "the status is real text: {out}");
        assert!(
            out.contains(r#"<span class="home-provenance__heading-accent">"#)
                && out.contains("then recorded on Solana."),
            "the accent line sits inside the one h2: {out}"
        );
        assert!(
            out.contains(r#"<ul class="home-provenance__pillars""#)
                && out.contains(r#"<h3 class="home-provenance__pillar-heading">"#),
            "the pillars are a list of tiles: {out}"
        );
        assert!(
            out.contains(r#"<p class="home-provenance__note">"#)
                && out.contains("<strong>lawyer-attested nodes</strong>"),
            "the notes render with their emphasis: {out}"
        );
        let service = out.find("home-service").expect("the service section");
        let provenance = out.find("home-provenance").expect("the provenance section");
        let practices = out.find("home-practices").expect("the practice boxes");
        assert!(
            service < provenance && provenance < practices,
            "prose, then the record, then the boxes: {out}"
        );
        assert!(
            !out.contains("firm-glow"),
            "the section's wash is its own, clipped inside the card: {out}"
        );
    }

    #[test]
    fn the_provenance_section_stays_out_of_the_markup_when_there_is_none() {
        for out in [html(), statement_only_html()] {
            assert!(!out.contains("home-provenance"), "no empty section: {out}");
        }
    }

    /// The `html()` fixture plus a provenance section.
    fn provenance_html() -> String {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        heading: "Ask companies to delete your data.".to_string(),
                        contact_href: "mailto:contact@neonlaw.com".to_string(),
                        contact_label: "Contact us".to_string(),
                        service: Some(ServiceSection {
                            heading: "What this practice does".to_string(),
                            body: vec![vec![CopyRun {
                                text: "We help.".to_string(),
                                emphasis: false,
                                href: None,
                            }]],
                        }),
                        company: None,
                        provenance: Some(ProvenanceSection {
                            overline: "How the record works".to_string(),
                            heading: "Verified by a lawyer,".to_string(),
                            heading_accent: "then recorded on Solana.".to_string(),
                            lead: "We verify the request first.".to_string(),
                            steps: vec![
                                ProvenanceStep {
                                    mark: ProvenanceMark::Request,
                                    label: "You send the request".to_string(),
                                    detail: "Name the company.".to_string(),
                                },
                                ProvenanceStep {
                                    mark: ProvenanceMark::Attorney,
                                    label: "A licensed attorney verifies it".to_string(),
                                    detail: "Reviewed before it goes out.".to_string(),
                                },
                                ProvenanceStep {
                                    mark: ProvenanceMark::Chain,
                                    label: "We upload the record to Solana".to_string(),
                                    detail: "A hash, never the request.".to_string(),
                                },
                            ],
                            ledger_heading: "Where your data has been removed from".to_string(),
                            ledger_caption: "An illustration, not a count.".to_string(),
                            ledger: vec![ProvenanceLedgerRow {
                                label: "A data broker".to_string(),
                                status: "Attested".to_string(),
                            }],
                            pillars: vec![ProvenancePillar {
                                heading: "Privacy".to_string(),
                                body: "Only a hash goes on the chain.".to_string(),
                            }],
                            notes: vec![vec![
                                CopyRun {
                                    text: "Our ".to_string(),
                                    emphasis: false,
                                    href: None,
                                },
                                CopyRun {
                                    text: "lawyer-attested nodes".to_string(),
                                    emphasis: true,
                                    href: None,
                                },
                                CopyRun {
                                    text: " are long-term provenance.".to_string(),
                                    emphasis: false,
                                    href: None,
                                },
                            ]],
                        }),
                        practices_heading: "The work".to_string(),
                        practices: vec![PracticeLink {
                            mark: PracticeMark::Gavel,
                            heading: "Data-deletion requests".to_string(),
                            body: "One scoped request.".to_string(),
                            href: "/services".to_string(),
                            logo_href: String::new(),
                            font_family: String::new(),
                            primary_color: String::new(),
                        }],
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    /// The page with nothing but its defaults: no service section, no boxes.
    fn statement_only_html() -> String {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent::default(),
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[cfg(feature = "server")]
    #[test]
    fn home_card_uses_chosen_attribution_only() {
        let card = home_testimonial_card(store::testimonials::PublishedTestimonial {
            id: uuid::Uuid::nil(),
            quote: "Chosen quote.".into(),
            attribution_label: Some("Chosen Label".into()),
        });
        assert_eq!(card.quote, "Chosen quote.");
        assert_eq!(card.attribution, "Chosen Label");
        assert!(card.detail.is_none());
        assert!(card.profile_image_url.is_none());
        assert!(card.product_label.is_none());
    }

    #[cfg(feature = "server")]
    #[test]
    fn home_card_blank_attribution_carries_no_identity() {
        let card = home_testimonial_card(store::testimonials::PublishedTestimonial {
            id: uuid::Uuid::nil(),
            quote: "Standalone quote.".into(),
            attribution_label: None,
        });
        assert_eq!(card.quote, "Standalone quote.");
        assert!(card.attribution.is_empty());
        assert!(card.detail.is_none());
        assert!(card.profile_image_url.is_none());
    }

    #[test]
    fn company_fees_add_the_first_package_to_the_daily_plan() {
        fn app() -> Element {
            rsx! {
                HomePage {
                    chrome: PublicChrome::default(),
                    content: HomeContent {
                        path: "/company".to_string(),
                        company: Some(CompanyContent {
                            membership_price: "$250".to_string(),
                            retainer_amount: 10_000,
                            drafting_packages: vec![[
                                "Contract".to_string(),
                                "$1,500".to_string(),
                                String::new(),
                            ]],
                            ..CompanyContent::default()
                        }),
                        ..HomeContent::default()
                    },
                }
            }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        for shown in ["10 days × $250 = $2,500", "$4,000", "$6,000", "$10,000"] {
            assert!(html.contains(shown));
        }
    }

    #[test]
    fn a_home_under_a_path_names_that_path() {
        let content = HomeContent {
            path: "/company".to_string(),
            ..HomeContent::default()
        };
        assert_eq!(content.page_path(), "/company");
        assert_eq!(HomeContent::default().page_path(), "/");
    }

    /// Only a video or a video-bearing social link makes a Post a home video.
    #[cfg(feature = "server")]
    #[test]
    fn a_post_joins_the_videos_only_with_a_video_or_a_reel() {
        let post = |video: Option<&str>, links: serde_json::Value| -> store::posts::Post {
            serde_json::from_value(serde_json::json!({
                "id": uuid::Uuid::nil(), "brand_key": views::brand::BrandKey::Neon.as_str(),
                "slug": "sample-post", "title": "Sample post", "description": "", "body_html": "",
                "status": "published", "inserted_at": "2026-12-03T20:00:00Z", "updated_at": "2026-12-03T20:00:00Z",
                "video_asset": video, "vertical_video": false, "selected_social_accounts": [], "social_links": links,
            }))
            .unwrap()
        };
        let link = |provider: &str, id: &str, permalink: &str| serde_json::json!([{"provider": provider, "account": "sample", "post_id": id, "permalink": permalink}]);
        assert!(
            home_video_post_with_publications(post(None, serde_json::json!([])), &[]).is_none()
        );
        let article = link(
            "linkedin",
            "1",
            "https://www.linkedin.com/feed/update/urn:li:share:1",
        );
        assert!(home_video_post_with_publications(post(None, article), &[]).is_none());
        let shown =
            home_video_post_with_publications(post(Some("sample.mp4"), serde_json::json!([])), &[])
                .unwrap();
        assert!(shown.video_url.is_some() && shown.social_links.is_empty());
        for (provider, permalink, label) in [
            (
                "facebook",
                "https://www.facebook.com/reel/1",
                Some("Facebook"),
            ),
            ("facebook", "https://www.facebook.com/sample/posts/1", None),
            (
                "tiktok",
                "https://www.tiktok.com/@sample/video/1",
                Some("TikTok"),
            ),
            (
                "instagram",
                "https://www.instagram.com/reel/1/",
                Some("Instagram"),
            ),
            ("instagram", "https://www.instagram.com/sample/", None),
        ] {
            let home =
                home_video_post_with_publications(post(None, link(provider, "1", permalink)), &[]);
            let labels = home.map(|home| home.social_links[0].label.clone());
            assert_eq!(labels.as_deref(), label);
        }
        let threads = link("threads", "1", "https://www.threads.net/@sample/post/1");
        assert!(home_video_post_with_publications(post(None, threads.clone()), &[]).is_none());
        let beside = home_video_post_with_publications(post(Some("sample.mp4"), threads), &[]);
        assert_eq!(beside.unwrap().social_links[0].label, "Threads");
    }

    #[test]
    fn the_call_to_action_yields_the_primary_style_only_to_a_separate_call() {
        let class = |phone: &str, contact_href: &str| {
            HomeContent {
                phone: phone.into(),
                contact_href: contact_href.into(),
                ..Default::default()
            }
            .cta_class()
        };
        let number = "+1 555 010 0100";
        assert_eq!(class(number, "/contact"), "nav-btn nav-btn--secondary");
        assert_eq!(class("", "/contact"), "nav-btn nav-btn--primary");
        assert_eq!(
            class(number, "tel:+15550100100"),
            "nav-btn nav-btn--primary"
        );
    }
}
