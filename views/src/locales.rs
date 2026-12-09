//! English marketing-copy catalogs for a brand crate.
//!
//! Public page copy lives in `locales/en/<brand-key>/*.yaml` beside the brand
//! crate that publishes it (a fixture may still use the flat
//! `locales/en/<page>.yaml` layout). The site still publishes one language:
//! these files are an authoring catalog, not a translated surface.
//! `{site_name}` and `{firm_email}` are the brand substitutions, and
//! `{shared:<key>}` pulls one sentence from the cross-repository catalog in
//! [`shared`]; everything a visitor reads is otherwise the YAML.
//!
//! [`parse_locale_file`] is the typed check `navigator project gate` runs so a
//! copy-only edit cannot land a document the brand crate cannot load.

use std::path::Path;

use serde::{Deserialize, Serialize};

mod daybridge;
mod estate;
mod privacy;
mod sibling_practice;
mod team;
pub use daybridge::DaybridgeCopy;
pub use privacy::PrivacyCopy;
pub use sibling_practice::SiblingPracticeCopy;
pub mod services;
pub mod shared;
pub use estate::EstateCopy;
pub use team::{TeamCopy, TeamMemberCopy, TeamProfileCopy};

/// The only locale directory the site publishes.
pub const DEFAULT_LOCALE: &str = "en";

/// Base page stems the Neon English catalog holds. Practice-only explainer
/// stems are recognized by [`locale_page_kind`] and declared by each brand.
///
/// `gateway-delete-your-debt` is the first of a family: a Neon-only practice
/// gateway, published solely under `neon/locales/en/neon/` and never shipped
/// by another `BrandKey` (see [`crate::brand::BrandKey::catalog_pages`]). Each
/// gateway page still deserializes as [`MarketingPageCopy`] like `lawyers`
/// does; only the stem is new.
pub const KNOWN_PAGES: &[&str] = &[
    "fractional-gc",
    "free-resources",
    "gateway-delete-your-data",
    "gateway-delete-your-debt",
    "gateway-divorce",
    "gateway-estate-planning",
    "gateway-immigration",
    "home",
    "immigration-citizenship",
    "immigration-consular-processing",
    "immigration-employment-visas",
    "immigration-family-green-cards",
    "immigration-free-support",
    "immigration-humanitarian-relief",
    "immigration-removal-defense",
    "immigration-uscis-notices",
    "lawyers",
    "legal-aid",
    "litigation",
    "notations",
];

/// Replace the two brand placeholders a catalog file may carry.
#[must_use]
pub fn interpolate(raw: &str, site_name: &str, firm_email: &str) -> String {
    raw.replace("{site_name}", site_name)
        .replace("{firm_email}", firm_email)
}

/// One run of published prose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CopyRun {
    pub text: String,
    #[serde(default)]
    pub emphasis: bool,
    #[serde(default)]
    pub code: bool,
    #[serde(default)]
    pub href: Option<String>,
}

/// A paragraph is the runs that compose it.
pub type Paragraph = Vec<CopyRun>;

/// A hero statement plus how many leading words take the brand colour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HeroLine {
    pub text: String,
    #[serde(default)]
    pub accent_words: usize,
}

/// The decorative mark a practice page or card opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PracticeMark {
    #[default]
    Scales,
    Handshake,
    Gavel,
    Technology,
    Helm,
}

/// Which visual language a marketing page wears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PageSkin {
    #[default]
    Marketing,
    Practice,
    /// Same Day Legal: the practice components in the Lex Tecnica brand kit.
    SameDayLegal,
    /// Neon's home: the practice components on the light surface.
    Home,
}

/// The firm home page catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeCopy {
    pub head_title: String,
    pub meta_description: String,
    /// The `og:description` a shared link previews. Absent falls back to
    /// `meta_description`.
    #[serde(default)]
    pub og_description: Option<String>,
    pub heading: String,
    /// A short line under the heading; absent renders none.
    #[serde(default)]
    pub tagline: String,
    pub lead: String,
    pub contact_label: String,
    #[serde(default)]
    pub pricing: Option<HomePricingCopy>,
    /// The heading over the home Lead form; empty keeps the shared default.
    #[serde(default)]
    pub lead_heading: String,
    /// What the visitor can expect after sending the Lead form; empty renders none.
    #[serde(default)]
    pub lead_intro: String,
    #[serde(default)]
    pub photo: Option<HomePhotoCopy>,
    #[serde(default)]
    pub service: Option<ServiceSectionCopy>,
    #[serde(default)]
    pub practices_heading: String,
    #[serde(default)]
    pub practices: Vec<PracticeLinkCopy>,
    /// How a request becomes a durable record. `None` renders no section, so
    /// a brand that keeps no such record publishes nothing about one.
    #[serde(default)]
    pub provenance: Option<ProvenanceSectionCopy>,
    /// Company counsel pricing and the illustrative notation flow.
    #[serde(default)]
    pub company: Option<CompanyCopy>,
    /// Lifetime estate planning, absent on other practice pages.
    #[serde(default)]
    pub estate: Option<EstateCopy>,
    /// Monthly data removal and privacy protection, priced per household.
    #[serde(default)]
    pub privacy: Option<PrivacyCopy>,
    /// The mutual-split divorce fee and scope.
    #[serde(default)]
    pub daybridge: Option<DaybridgeCopy>,
}

/// Homepage highlights selected from the service fee schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomePricingCopy {
    pub service_ids: Vec<String>,
    pub starting_at_label: Option<String>,
    pub link_label: String,
    pub note: String,
}

/// A rights-cleared public photo. The loader resolves `src` through the asset lane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomePhotoCopy {
    pub src: String,
    pub alt: String,
    pub caption: String,
}

/// The home page's provenance section: the flow a request follows, the
/// ledger illustration beside it, and the prose under both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceSectionCopy {
    pub overline: String,
    pub heading: String,
    /// A second line of the heading set in the brand gradient. Empty renders
    /// the heading alone.
    #[serde(default)]
    pub heading_accent: String,
    #[serde(default)]
    pub lead: String,
    /// The flow, in order. Each step is drawn as a node on a rail.
    #[serde(default)]
    pub steps: Vec<ProvenanceStepCopy>,
    pub ledger_heading: String,
    /// What the ledger illustrates, said plainly beside it.
    #[serde(default)]
    pub ledger_caption: String,
    /// The ledger rows: a place a request went, and the record that followed.
    #[serde(default)]
    pub ledger: Vec<ProvenanceLedgerRowCopy>,
    /// What the record is for, as three or so tiles: privacy, security, and
    /// the federated work of the nodes.
    #[serde(default)]
    pub pillars: Vec<ProvenancePillarCopy>,
    #[serde(default)]
    pub notes: Vec<Paragraph>,
}

/// One tile under the provenance flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenancePillarCopy {
    pub heading: String,
    pub body: String,
}

/// The decorative mark a provenance step opens on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceMark {
    #[default]
    Request,
    Attorney,
    Chain,
}

/// One step of the provenance flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceStepCopy {
    #[serde(default)]
    pub mark: ProvenanceMark,
    pub label: String,
    pub detail: String,
}

/// One row of the provenance ledger illustration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceLedgerRowCopy {
    pub label: String,
    pub status: String,
}

/// The home page's one service section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSectionCopy {
    pub heading: String,
    pub body: Vec<Paragraph>,
}

/// One practice box at the foot of the home page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PracticeLinkCopy {
    pub mark: PracticeMark,
    pub heading: String,
    pub body: String,
    pub href: String,
}

/// The `/disputes` catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LitigationCopy {
    pub head_title: String,
    pub meta_description: String,
    /// The `og:description` a shared link previews. Absent falls back to
    /// `meta_description`.
    #[serde(default)]
    pub og_description: Option<String>,
    pub eyebrow: String,
    pub heading: HeroLine,
    pub lead: String,
    pub cta_label: String,
    pub body: Vec<Paragraph>,
}

/// The free court-form catalog's words around the registry rows. The rows
/// themselves never pass through here — they come from the checked-in court
/// seeds (`store/src/court_seeds.rs`)
/// — so this catalog holds only the promises (free of charge, no outcome
/// promised), the table labels, and the empty states. `{jurisdiction}` in
/// `meta_description` and `courts_heading` is filled with the jurisdiction's
/// seeded display name by the page builder; the other brand placeholders
/// (`{site_name}`, `{firm_email}`) resolve through the usual locale loader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeResourcesCopy {
    pub head_title: String,
    pub meta_description: String,
    pub title: String,
    pub lede: String,
    /// The promise that everything on the page is free of charge.
    pub free_statement: String,
    /// The promise that using the page promises no court outcome.
    pub no_outcome: String,
    /// The jurisdiction page's courts heading; `{jurisdiction}` filled by the
    /// page builder.
    pub courts_heading: String,
    pub filing_office_label: String,
    pub fee_label: String,
    pub fee_waiver_label: String,
    pub source_label: String,
    pub blank_label: String,
    /// A court whose registry form list is empty.
    pub empty_court: String,
    /// A jurisdiction with no courts at all — reachable only if the registry
    /// grows one, so the page builder's data-driven shape already covers it.
    pub empty_jurisdiction: String,
    pub footnote: String,
    /// The index page's link label for the machine-readable JSON endpoint.
    pub json_label: String,
}

/// One of the three words the fractional-GC practice is named by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtueCopy {
    pub word: String,
    pub body: String,
}

/// One flat-fee pricing card the fractional-GC page publishes for the base
/// retainer itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingCardCopy {
    pub title: String,
    pub price: String,
    #[serde(default)]
    pub cadence: Option<String>,
    pub blurb: String,
    #[serde(default)]
    pub features: Vec<String>,
    /// Whole-dollar day rate the flat fee works out to, e.g. `10` for a fee
    /// that comes out to $10 a day. Draws a small banknote glyph beside the
    /// price. Absent renders no glyph.
    #[serde(default)]
    pub day_rate_bill: Option<u16>,
}

/// The `/business` catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionalCopy {
    pub head_title: String,
    pub meta_description: String,
    /// The `og:description` a shared link previews. Absent falls back to
    /// `meta_description`.
    #[serde(default)]
    pub og_description: Option<String>,
    pub eyebrow: String,
    pub heading: HeroLine,
    pub lead: String,
    pub cta_label: String,
    pub virtues: Vec<VirtueCopy>,
    pub fee_heading: String,
    pub fee_body: String,
    #[serde(default)]
    pub pricing: Vec<PricingCardCopy>,
    pub closing_heading: String,
    pub closing_body: String,
    pub closing_email: String,
}

/// The hero's one call to action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HeroCtaCopy {
    pub href: String,
    pub label: String,
}

/// One card in a card band.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CardCopy {
    pub title: String,
    /// Registered brand key for a directory card’s identity.
    #[serde(default)]
    pub brand: Option<String>,
    #[serde(default)]
    pub chips: Vec<String>,
    #[serde(default)]
    pub body: Vec<Paragraph>,
    #[serde(default)]
    pub href: Option<String>,
    #[serde(default)]
    pub href_label: Option<String>,
    /// The billing cadence, when the band renders in the pricing-card style
    /// (`/year`, `/day`, "flat fee"). Read only when the band's own
    /// `pricing_style` is set; ignored otherwise.
    #[serde(default)]
    pub cadence: Option<String>,
    /// Bullet features, rendered only in the pricing-card style.
    #[serde(default)]
    pub features: Vec<String>,
    /// Whole-dollar day rate the flat fee works out to, read only in the
    /// pricing-card style. See [`PricingCardCopy::day_rate_bill`].
    #[serde(default)]
    pub day_rate_bill: Option<u16>,
}

/// One example search the services band offers as a chip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SearchExampleCopy {
    pub label: String,
    pub query: String,
}

/// One entry in a numbered walk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StepCopy {
    pub title: String,
    #[serde(default)]
    pub body: Vec<Paragraph>,
    /// A screenshot under the step: an asset key and its alt text.
    #[serde(default)]
    pub image: Option<StepImageCopy>,
    /// What this stage costs. Any priced step turns the band into a path of
    /// stages with price tags.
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
}

/// A step's screenshot, published to the asset origin under `asset_key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StepImageCopy {
    pub asset_key: String,
    pub alt: String,
}

/// One labeled place in a Project's connected-work diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProjectNetworkNodeCopy {
    pub label: String,
    pub detail: String,
}

/// The package-manager route beside the download boxes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PackageInstallCopy {
    pub heading: String,
    #[serde(default)]
    pub body: Vec<Paragraph>,
}

/// One check a subscription runs, as its app lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AppCheckCopy {
    pub title: String,
    #[serde(default)]
    pub detail: String,
}

/// One horizontal band of a marketing page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BandCopy {
    Photos {
        items: Vec<StepImageCopy>,
    },
    Enrollment {
        heading: String,
        body: String,
        steps: Vec<String>,
        next_label: String,
        back_label: String,
        submit_label: String,
        booking_label: String,
        booking_body: String,
    },
    Statement {
        heading: String,
        #[serde(default)]
        lead: String,
        #[serde(default)]
        body: Vec<Paragraph>,
    },
    Cards {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        items: Vec<CardCopy>,
        /// Render this band's cards with the shared "Navigator-UX" pricing-card
        /// treatment (the same one `/business` uses) instead of the plain
        /// grid. A card's `href`/`href_label` become its call to action, and
        /// its first chip becomes the price beside `cadence`.
        #[serde(default)]
        pricing_style: bool,
    },
    /// A public presentation video whose asset can be replaced in the catalog.
    Video {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        label: String,
        asset_key: String,
    },
    Steps {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        items: Vec<StepCopy>,
    },
    /// The firm's individual services, rendered from the brand's
    /// `services-catalog.yaml` rather than listed here.
    ///
    /// The services are a schedule of work with identifiers and fees; this
    /// band is the page copy *around* them — the heading, the search chrome, a
    /// reader sees when the search finds nothing, and the two regulated badges.
    /// Keeping the two apart is what lets the schedule be exported and
    /// consumed while the page copy stays page copy.
    Services {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        search_label: String,
        search_placeholder: String,
        submit_label: String,
        #[serde(default)]
        examples: Vec<SearchExampleCopy>,
        fee_label: String,
        includes_label: String,
        /// The chip a Notation package carries.
        package_badge: String,
        /// The label above a package's included Notations.
        package_members_label: String,
        /// The chip a service requiring a plan carries.
        members_badge: String,
        /// The chip a service carrying a government charge carries. A
        /// regulated disclosure, not decoration.
        state_fee_badge: String,
        empty: String,
        empty_help: String,
        clear_label: String,
    },
    ProjectNetwork {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        center_eyebrow: String,
        #[serde(default)]
        center_heading: String,
        #[serde(default)]
        center_detail: String,
        #[serde(default)]
        left_lane_label: String,
        #[serde(default)]
        right_lane_label: String,
        #[serde(default)]
        left: Vec<ProjectNetworkNodeCopy>,
        #[serde(default)]
        right: Vec<ProjectNetworkNodeCopy>,
        #[serde(default)]
        mcp_tools: Vec<String>,
        #[serde(default)]
        agentic_coding_tools: Vec<String>,
        #[serde(default)]
        saas_tools: Vec<String>,
    },
    Downloads {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        archive_label: String,
        #[serde(default)]
        package: Option<PackageInstallCopy>,
    },
    /// A subscription's phone app, drawn as an iPhone listing the checks it
    /// runs and, when `android_items` is authored, a Pixel showing a second
    /// screen, beside the two store badges.
    AppPreview {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        app_name: String,
        app_subtitle: String,
        /// The price the listing shows. Empty lets the page fill it from the
        /// subscription's own catalog.
        #[serde(default)]
        price: String,
        install_label: String,
        checks_heading: String,
        checks: Vec<AppCheckCopy>,
        /// The Pixel screen's heading. Unused when `android_items` is empty.
        #[serde(default)]
        android_heading: String,
        /// The Pixel's screen. Empty draws the iPhone alone.
        #[serde(default)]
        android_items: Vec<AppCheckCopy>,
        app_store_label: String,
        play_store_label: String,
        /// Shown on both badges while the apps are not yet published.
        availability: String,
    },
    Cta {
        heading: String,
        #[serde(default)]
        body: Option<String>,
        email: String,
        #[serde(default)]
        action: Option<HeroCtaCopy>,
    },
    /// A titled run of statistics: the value, what it measures, and the
    /// qualifier that keeps the claim honest.
    Stats {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        items: Vec<StatEntryCopy>,
    },
    /// A titled run of client testimonials, rendered by the shared
    /// `TestimonialSection` component.
    Testimonials {
        #[serde(default)]
        anchor: String,
        overline: String,
        heading: String,
        #[serde(default)]
        description: Option<String>,
        items: Vec<TestimonialEntryCopy>,
    },
}

/// One statistic in a [`BandCopy::Stats`] band.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatEntryCopy {
    /// The headline figure, typeset large: `99%`, `7 weeks`, `No upfront`.
    pub value: String,
    /// What the figure measures.
    pub label: String,
    /// The qualifier the figure travels with (`for many qualifying due
    /// process matters`, `*`). A stat without its qualifier is a bare
    /// advertising claim, so the field is required rather than defaulted.
    pub note: String,
}

/// One attributed client review in a [`BandCopy::Testimonials`] band.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestimonialEntryCopy {
    /// Who said it, as published.
    pub author: String,
    /// When the review is from — the engagement it came out of, or the date
    /// it was left.
    pub when: String,
    /// The review itself.
    pub body: String,
}

/// A marketing page (`/legal-aid`, `/services`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketingPageCopy {
    /// Local decorative artwork for the hero.
    #[serde(default)]
    pub hero_artwork: Option<String>,
    pub head_title: String,
    pub meta_description: String,
    /// The `og:description` a shared link previews. Absent falls back to
    /// `meta_description`.
    #[serde(default)]
    pub og_description: Option<String>,
    pub title: String,
    #[serde(default)]
    pub hero_mark: Option<PracticeMark>,
    #[serde(default)]
    pub tagline: String,
    #[serde(default)]
    pub hero_lines: Vec<HeroLine>,
    #[serde(default)]
    pub hero_lead: String,
    #[serde(default)]
    pub hero_lead_runs: Paragraph,
    #[serde(default)]
    pub hero_cta: Option<HeroCtaCopy>,
    #[serde(default)]
    pub skin: PageSkin,
    #[serde(default)]
    pub bands: Vec<BandCopy>,
}

/// Which typed document a catalog filename must deserialize as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalePageKind {
    Home,
    Litigation,
    Transactional,
    Marketing,
    Team,
    /// `free-resources` — the free court-form catalog's words around the
    /// rows. The rows themselves never pass through here: they come from
    /// `store/src/court_seeds.rs`, and the page builder joins them to this copy.
    FreeResources,
    /// `shared.yaml` — the cross-repository copy catalog, not a page.
    Shared,
    /// `services-catalog.yaml` — the structured individual-services schedule
    /// `/services` renders, not a page of its own.
    ServicesCatalog,
}

/// The page kind for a catalog stem, if the stem is one this catalog publishes.
#[must_use]
pub fn locale_page_kind(stem: &str) -> Option<LocalePageKind> {
    match stem {
        "home" => Some(LocalePageKind::Home),
        "team" => Some(LocalePageKind::Team),
        "litigation" => Some(LocalePageKind::Litigation),
        "free-resources" => Some(LocalePageKind::FreeResources),
        "fractional-gc" => Some(LocalePageKind::Transactional),
        "lawyers"
        | "legal-aid"
        | "notations"
        | "services"
        | "explainer-ppp"
        | "gateway-delete-your-data"
        | "gateway-delete-your-debt"
        | "gateway-divorce"
        | "gateway-estate-planning"
        | "gateway-immigration"
        | "immigration-citizenship"
        | "immigration-consular-processing"
        | "immigration-employment-visas"
        | "immigration-family-green-cards"
        | "immigration-free-support"
        | "immigration-humanitarian-relief"
        | "immigration-removal-defense"
        | "immigration-uscis-notices"
        | "home-marketing"
        | "private-estate-plan"
        | "apple-estate-plan"
        | "mobile-app" => Some(LocalePageKind::Marketing),
        shared::SHARED_CATALOG_STEM => Some(LocalePageKind::Shared),
        services::SERVICES_CATALOG_STEM => Some(LocalePageKind::ServicesCatalog),
        _ => None,
    }
}

/// One catalog file under `locales/`.
///
/// Two layouts are valid, both English-only:
///
/// - `locales/<locale>/<page>.yaml` — a fixture or a single-brand tree
/// - `locales/<locale>/<brand-key>/<page>.yaml` — a house-of-brands tree
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocaleYamlParts<'a> {
    pub locale: &'a str,
    pub brand_key: Option<&'a str>,
    pub stem: &'a str,
}

/// Whether `path` is a brand locale catalog file.
#[must_use]
pub fn is_locale_yaml_path(path: &Path) -> bool {
    locale_yaml_parts(path).is_some()
}

/// The locale directory, optional brand-key directory, and page stem.
#[must_use]
pub fn locale_yaml_parts(path: &Path) -> Option<LocaleYamlParts<'_>> {
    let ext = path.extension()?.to_str()?;
    if !ext.eq_ignore_ascii_case("yaml") && !ext.eq_ignore_ascii_case("yml") {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let parent = path.parent()?;
    let parent_name = parent.file_name()?.to_str()?;
    let grandparent = parent.parent()?;
    if grandparent.file_name()?.to_str()? == "locales" {
        return Some(LocaleYamlParts {
            locale: parent_name,
            brand_key: None,
            stem,
        });
    }
    let catalog_root = grandparent.parent()?;
    if catalog_root.file_name()?.to_str()? != "locales" {
        return None;
    }
    let locale = grandparent.file_name()?.to_str()?;
    Some(LocaleYamlParts {
        locale,
        brand_key: Some(parent_name),
        stem,
    })
}

/// Deserialize one catalog file as the page its stem names.
///
/// `stem` is the filename without extension (`home`, `litigation`). The YAML is
/// checked as authored — placeholders stay in the strings — so validate does
/// not need a mounted brand.
pub fn parse_locale_file(stem: &str, yaml: &str) -> Result<(), String> {
    let kind = locale_page_kind(stem).ok_or_else(|| {
        format!(
            "unknown locale page `{stem}`; expected one of {}, or `{}`, or `{}`",
            KNOWN_PAGES.join(", "),
            shared::SHARED_CATALOG_STEM,
            services::SERVICES_CATALOG_STEM
        )
    })?;
    if kind == LocalePageKind::Shared {
        return shared::SharedCatalog::parse(yaml).map(|_| ());
    }
    if kind == LocalePageKind::ServicesCatalog {
        return services::ServicesCatalog::parse(yaml).map(|_| ());
    }
    // A page catalog is checked as authored: `{site_name}`, `{firm_email}`,
    // and `{shared:<key>}` all stay in the strings, so validate needs neither
    // a mounted brand nor the shared catalog beside it. What it can still
    // prove is that no *other* brace reaches a reader as a literal.
    shared::check_page_placeholders(stem, yaml)?;
    match kind {
        LocalePageKind::Home => deserialize::<HomeCopy>(stem, yaml),
        LocalePageKind::Litigation => deserialize::<LitigationCopy>(stem, yaml),
        LocalePageKind::Transactional => deserialize::<TransactionalCopy>(stem, yaml),
        LocalePageKind::Marketing => deserialize::<MarketingPageCopy>(stem, yaml),
        LocalePageKind::Team => deserialize::<TeamCopy>(stem, yaml),
        LocalePageKind::FreeResources => deserialize::<FreeResourcesCopy>(stem, yaml),
        LocalePageKind::Shared | LocalePageKind::ServicesCatalog => {
            unreachable!("handled above")
        }
    }
}

fn deserialize<T: for<'de> Deserialize<'de>>(stem: &str, yaml: &str) -> Result<(), String> {
    serde_yaml::from_str::<T>(yaml)
        .map(|_| ())
        .map_err(|err| format!("{stem}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolate_replaces_the_two_brand_placeholders() {
        let out = interpolate(
            "{site_name} writes to {firm_email}",
            "Neon Law",
            "contact@neonlaw.com",
        );
        assert_eq!(out, "Neon Law writes to contact@neonlaw.com");
    }

    #[test]
    fn home_catalog_deserializes() {
        parse_locale_file(
            "home",
            r#"
head_title: "{site_name} | Home"
meta_description: Everyone deserves access to justice.
heading: Everyone deserves access to justice.
lead: We fight for people.
contact_label: Contact us
service:
  heading: We are by your side.
  body:
    - - text: We stand with people.
practices_heading: Our complementary practice
practices:
  - mark: technology
    heading: Individual services
    body: We handle one-time matters at a published fee.
    href: /services
"#,
        )
        .expect("home catalog");
    }

    /// The provenance section is optional, and when present its steps and
    /// ledger rows deserialize as typed copy rather than free-form maps.
    #[test]
    fn home_catalog_deserializes_a_provenance_section() {
        parse_locale_file(
            "home",
            r#"
head_title: "{site_name} | Home"
meta_description: Ask companies to delete your data.
heading: Ask companies to delete your data.
lead: A licensed attorney helps.
contact_label: Contact us
provenance:
  overline: How the record works
  heading: Verified, then recorded.
  lead: We verify the request first.
  steps:
    - mark: request
      label: You send the request
      detail: Name the company.
    - mark: attorney
      label: A licensed attorney verifies it
      detail: Reviewed before it goes out.
    - mark: chain
      label: We upload the record to Solana
      detail: A hash, never the request.
  ledger_heading: Where your data has been removed from
  ledger_caption: An illustration, not a count.
  ledger:
    - label: A data broker
      status: Attested
  pillars:
    - heading: Privacy
      body: Only a hash goes on the chain.
  notes:
    - - text: Our lawyer-attested nodes are long-term provenance.
"#,
        )
        .expect("home catalog with provenance");
        // An unknown mark is a typo in the catalog, not a fourth glyph.
        let err = parse_locale_file(
            "home",
            r"
head_title: Home
meta_description: d
heading: h
lead: l
contact_label: c
provenance:
  overline: o
  heading: h
  ledger_heading: l
  steps:
    - mark: rocket
      label: x
      detail: y
",
        )
        .expect_err("unknown mark");
        assert!(err.contains("rocket"), "{err}");
    }

    #[test]
    fn litigation_catalog_deserializes() {
        parse_locale_file(
            "litigation",
            r#"
head_title: "{site_name} | Litigation"
meta_description: Litigation attorneys built for speed.
eyebrow: Values-Based Litigation
heading:
  text: Litigation built for speed.
  accent_words: 1
lead: Our strategy is generally the same.
cta_label: Contact us
body:
  - - text: We represent those who have not been justly seen.
    - text: Neon Law Navigator
      href: /
"#,
        )
        .expect("litigation catalog");
    }

    #[test]
    fn marketing_catalog_deserializes_a_downloads_band() {
        parse_locale_file(
            "legal-aid",
            r#"
head_title: "Neon Law Navigator — {site_name}"
meta_description: Agentic lawyering, declared in Git.
title: Neon Law Navigator
hero_mark: helm
tagline: Agentic lawyering, declared in Git.
skin: marketing
bands:
  - kind: downloads
    anchor: download
    overline: Download
    heading: Run Navigator yourself
    archive_label: every release
    package:
      heading: Install with Homebrew
      body:
        - - text: On a Mac this is the route we recommend.
  - kind: cta
    heading: Co-Counsel a Pro Bono Case with Us
    email: "{firm_email}"
"#,
        )
        .expect("downloads catalog");
    }

    /// A Neon-only practice gateway deserializes as a `MarketingPageCopy` like
    /// `legal-aid` and `services` do; only the stem is new.
    #[test]
    fn gateway_catalog_deserializes() {
        parse_locale_file(
            "gateway-delete-your-debt",
            r#"
head_title: "Debt-collection defense | {site_name}"
meta_description: Debt-collection defense is offered through DeleteYourDebt.com.
title: Debt-collection defense
tagline: Defend yourself against debt collectors.
hero_mark: scales
hero_lead: >-
  Collection-lawsuit defense is offered through DeleteYourDebt.com. It does not
  settle debts or negotiate balances.
hero_cta:
  href: "https://www.deleteyourdebt.com/"
  label: Visit DeleteYourDebt.com
skin: practice
"#,
        )
        .expect("gateway catalog");
        assert_eq!(
            locale_page_kind("gateway-delete-your-debt"),
            Some(LocalePageKind::Marketing)
        );
    }

    /// A gateway catalog is still a `MarketingPageCopy`: a missing required
    /// field fails the same way it would on `navigator` or `services`, and a
    /// `hero_cta` with no `label` fails too — the CTA's label is what names
    /// the destination, so it cannot be silently absent.
    #[test]
    fn gateway_catalog_rejects_missing_or_invalid_fields() {
        let err = parse_locale_file(
            "gateway-delete-your-debt",
            "meta_description: d\ntitle: t\n",
        )
        .expect_err("missing head_title");
        assert!(err.contains("gateway-delete-your-debt"), "{err}");

        let err = parse_locale_file(
            "gateway-delete-your-debt",
            r#"
head_title: "Debt-collection defense | {site_name}"
meta_description: d
title: t
hero_cta:
  href: "https://www.deleteyourdebt.com/"
"#,
        )
        .expect_err("hero_cta with no label");
        assert!(err.contains("label"), "{err}");
    }

    /// The services catalog reaches its own validator through the same
    /// `parse_locale_file` seam every page does, so `navigator project gate`'s
    /// locale pass covers it under `Y002` with no change to the walker.
    #[test]
    fn the_services_catalog_stem_routes_to_its_validator() {
        assert_eq!(
            locale_page_kind(services::SERVICES_CATALOG_STEM),
            Some(LocalePageKind::ServicesCatalog)
        );
        // Built from the supported version rather than a literal, so a
        // version bump cannot silently turn this into a test of the version
        // check instead of the category-label rule it asserts.
        // A catalog labels only the categories its services name, so the
        // fixture needs one service on an unlabelled shelf to trip the rule.
        let err = parse_locale_file(
            services::SERVICES_CATALOG_STEM,
            &format!(
                "catalog_version: {}\nflat_fee: $50\ncategories: []\nservices:\n  - id: llc\n    \
                 item: '1101'\n    name: Start a company\n    blurb: Set up an LLC.\n    \
                 category: company\n    amount: $100\n    period: per form\n    includes:\n      \
                 - Prepare the papers\n",
                services::SUPPORTED_CATALOG_VERSION
            ),
        )
        .expect_err("a service whose category has no label");
        assert!(err.contains("category `company` has no label"), "{err}");
    }

    #[test]
    fn unknown_stem_is_refused() {
        let err = parse_locale_file("about", "title: About\n").expect_err("unknown stem");
        assert!(err.contains("unknown locale page `about`"), "{err}");
        // Both non-page catalogs are named, so the message tells an author
        // every stem this directory accepts.
        assert!(err.contains(shared::SHARED_CATALOG_STEM), "{err}");
        assert!(err.contains(services::SERVICES_CATALOG_STEM), "{err}");
    }

    #[test]
    fn missing_required_field_is_refused() {
        let err = parse_locale_file("home", "heading: Hello\n").expect_err("incomplete home");
        assert!(err.contains("home:"), "{err}");
    }

    #[test]
    fn locale_yaml_parts_reads_the_locales_en_layout() {
        let path = Path::new("/tmp/neon/locales/en/home.yaml");
        assert_eq!(
            locale_yaml_parts(path),
            Some(LocaleYamlParts {
                locale: "en",
                brand_key: None,
                stem: "home",
            })
        );
        assert!(is_locale_yaml_path(path));
        assert!(!is_locale_yaml_path(Path::new("/tmp/seeds/Person.yaml")));
    }

    #[test]
    fn locale_yaml_parts_reads_a_brand_keyed_catalog() {
        let path = Path::new("/tmp/neon/locales/en/delete-your-data/home.yaml");
        assert_eq!(
            locale_yaml_parts(path),
            Some(LocaleYamlParts {
                locale: "en",
                brand_key: Some("delete-your-data"),
                stem: "home",
            })
        );
        assert!(is_locale_yaml_path(path));
    }

    #[test]
    fn every_known_page_has_a_kind() {
        for page in KNOWN_PAGES {
            assert!(
                locale_page_kind(page).is_some(),
                "{page} must map to a typed catalog"
            );
        }
    }
}

/// The company-counsel home page, authored entirely in the home catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CompanyCopy {
    pub principles: Vec<[String; 2]>,
    pub services_heading: String,
    pub services_note: String,
    pub services_link: String,
    pub services: Vec<[String; 2]>,
    pub community_heading: String,
    pub community_body: String,
    pub community_links: Vec<[String; 2]>,
    pub booking_href: String,
    pub pricing_link: String,
    pub retainer_note: String,
    pub retainer_amount: u32,
    pub simulator_heading: String,
    pub simulator_body: String,
    pub simulator_days_label: String,
    pub simulator_plan_label: String,
    pub simulator_contract_label: String,
    pub simulator_total_label: String,
    pub simulator_note: String,
    pub packages: Vec<String>,
    pub pricing_heading: String,
    pub video_label: String,
    pub membership_label: String,
    pub membership_prefix: String,
    pub membership_price: String,
    pub membership_unit: String,
    pub membership_body: String,
    pub membership_features: Vec<String>,
    pub page_note: String,
    pub drafting_heading: String,
    pub drafting_packages: Vec<[String; 3]>,
    pub closing_heading: String,
    pub closing_body: String,
    pub litigation_heading: String,
    pub litigation_link: String,
    pub litigation_price: String,
    pub litigation_unit: String,
    pub litigation_body: String,
    pub litigation_note: String,
    pub navigator_heading: String,
    pub navigator_body: String,
    pub navigator_link: String,
}
