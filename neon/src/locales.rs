//! Load each house brand's English marketing catalog and map it onto page types.
//!
//! The words live in `locales/en/<brand-key>/*.yaml`, and the sentences more
//! than one page or brand publishes live once in `locales/en/shared.yaml`.
//! This module is the only Rust that reads either: pick the directory for the
//! request's `BrandKey`, resolve `{shared:<key>}` against the shared catalog,
//! interpolate the brand placeholders, deserialize, and fill the few runtime
//! fields a YAML file cannot know (the day-rate photo URL, the CLI release
//! archives). Editing published copy is a YAML change.

use views::brand::BrandKey;
use views::locales::{
    interpolate, BandCopy, CardCopy, CopyRun, HeroCtaCopy, HeroLine, HomeCopy, LitigationCopy,
    MarketingPageCopy, PackageInstallCopy, PageSkin, Paragraph, PracticeLinkCopy, PracticeMark,
    PricingCardCopy, ProjectNetworkNodeCopy, ProvenanceLedgerRowCopy, ProvenanceMark,
    ProvenancePillarCopy, ProvenanceSectionCopy, ProvenanceStepCopy, ServiceSectionCopy, StepCopy,
    TransactionalCopy, VirtueCopy,
};
use webapp::components::DayRateBadge;
use webapp::lead_capture::LeadCaptureCopy;
use webapp::marketing_page::{
    Band, Card, Download, HeroCta, PackageInstall, PageContent, ProjectNetworkNode, Run, Step,
    TestimonialEntry,
};

/// The shared copy catalog: a sentence several pages or brands publish,
/// authored once and referenced as `{shared:<key>}`.
const SHARED_CATALOG_YAML: &str = include_str!("../locales/en/shared.yaml");

const NEON_HOME_YAML: &str = include_str!("../locales/en/neon/home.yaml");
const NEON_LITIGATION_YAML: &str = include_str!("../locales/en/neon/litigation.yaml");
const NEON_FRACTIONAL_GC_YAML: &str = include_str!("../locales/en/neon/fractional-gc.yaml");
const NEON_NOTATIONS_YAML: &str = include_str!("../locales/en/neon/notations.yaml");
const NEON_LEGAL_AID_YAML: &str = include_str!("../locales/en/neon/legal-aid.yaml");
const NEON_LAWYERS_YAML: &str = include_str!("../locales/en/neon/lawyers.yaml");
const NEON_FREE_RESOURCES_YAML: &str = include_str!("../locales/en/neon/free-resources.yaml");
/// `/delete-your-data` — Neon's own gateway to the DeleteYourData.com
/// practice.
const NEON_GATEWAY_DELETE_YOUR_DATA_YAML: &str =
    include_str!("../locales/en/neon/gateway-delete-your-data.yaml");
/// Neon's home: agentic lawyering for everyone.
const NEON_HOME_MARKETING_YAML: &str = include_str!("../locales/en/neon/home-marketing.yaml");
/// `/estate-planning` — Neon's own gateway to the Vesta Estate Planning
/// practice.
const NEON_GATEWAY_ESTATE_PLANNING_YAML: &str =
    include_str!("../locales/en/neon/gateway-estate-planning.yaml");
/// `/divorce` — Neon's own gateway to the Daybridge Divorce practice.
const NEON_GATEWAY_DIVORCE_YAML: &str = include_str!("../locales/en/neon/gateway-divorce.yaml");
/// Neon's individual service records supply the public start routes.
const NEON_SERVICES_CATALOG_YAML: &str = include_str!("../locales/en/neon/services-catalog.yaml");
const DELETE_YOUR_DATA_HOME_YAML: &str = include_str!("../locales/en/delete-your-data/home.yaml");
const VESTA_HOME_YAML: &str = include_str!("../locales/en/vesta/home.yaml");
const VESTA_FREE_RESOURCES_YAML: &str = include_str!("../locales/en/vesta/free-resources.yaml");
const VESTA_SERVICES_YAML: &str = include_str!("../locales/en/vesta/services.yaml");
const ABHAYA_HOME_YAML: &str = include_str!("../locales/en/abhaya/home.yaml");
const ABHAYA_SERVICES_YAML: &str = include_str!("../locales/en/abhaya/services.yaml");
const ABHAYA_SERVICES_CATALOG_YAML: &str =
    include_str!("../locales/en/abhaya/services-catalog.yaml");
const GUIEB_SHOOK_HOME_YAML: &str = include_str!("../locales/en/guieb-shook/home.yaml");
const CINCH_HOME_YAML: &str = include_str!("../locales/en/cinch/home.yaml");
const DAYBRIDGE_HOME_YAML: &str = include_str!("../locales/en/daybridge/home.yaml");
const DAYBRIDGE_SERVICES_YAML: &str = include_str!("../locales/en/daybridge/services.yaml");
const DELETE_YOUR_DATA_SERVICES_YAML: &str =
    include_str!("../locales/en/delete-your-data/services.yaml");

/// The shipped shared catalog, parsed and validated once.
///
/// Every page load resolves references against it, so it is parsed on first
/// use and kept. `navigator project gate` (`Y002`) is the gate that keeps the
/// parse infallible, and the `shared_catalog_is_valid` test below proves it
/// in the Rust suite.
#[must_use]
pub fn shared_catalog() -> &'static views::locales::shared::SharedCatalog {
    static CATALOG: std::sync::OnceLock<views::locales::shared::SharedCatalog> =
        std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        views::locales::shared::SharedCatalog::parse(SHARED_CATALOG_YAML).expect(
            "invariant: locales/en/shared.yaml is valid; navigator project gate Y002 is the gate",
        )
    })
}

/// The shipped YAML for `key`'s `page` stem, if that brand publishes it.
#[must_use]
pub fn catalog_yaml(key: BrandKey, page: &str) -> Option<&'static str> {
    match (key, page) {
        (BrandKey::Neon, "home") => Some(NEON_HOME_YAML),
        (BrandKey::Neon, "free-resources") => Some(NEON_FREE_RESOURCES_YAML),
        (BrandKey::Vesta, "home") => Some(VESTA_HOME_YAML),
        (BrandKey::Vesta, "free-resources") => Some(VESTA_FREE_RESOURCES_YAML),
        (BrandKey::Vesta, "probate") => Some(include_str!("../locales/en/vesta/probate.yaml")),
        (BrandKey::Vesta, "services") => Some(VESTA_SERVICES_YAML),
        (BrandKey::Abhaya, "home") => Some(ABHAYA_HOME_YAML),
        (BrandKey::Abhaya, "h1b") => Some(include_str!("../locales/en/abhaya/h1b.yaml")),
        (BrandKey::Abhaya, "o1") => Some(include_str!("../locales/en/abhaya/o1.yaml")),
        (BrandKey::Abhaya, "tn") => Some(include_str!("../locales/en/abhaya/tn.yaml")),
        (BrandKey::Abhaya, "e1") => Some(include_str!("../locales/en/abhaya/e1.yaml")),
        (BrandKey::Abhaya, "eb1") => Some(include_str!("../locales/en/abhaya/eb1.yaml")),
        (BrandKey::Abhaya, "e2") => Some(include_str!("../locales/en/abhaya/e2.yaml")),
        (BrandKey::Abhaya, "e3") => Some(include_str!("../locales/en/abhaya/e3.yaml")),
        (BrandKey::Abhaya, "j1") => Some(include_str!("../locales/en/abhaya/j1.yaml")),
        (BrandKey::Abhaya, "l1") => Some(include_str!("../locales/en/abhaya/l1.yaml")),
        (BrandKey::Abhaya, "p1") => Some(include_str!("../locales/en/abhaya/p1.yaml")),
        (BrandKey::Abhaya, "r1") => Some(include_str!("../locales/en/abhaya/r1.yaml")),
        (BrandKey::Abhaya, "niw") => Some(include_str!("../locales/en/abhaya/niw.yaml")),
        (BrandKey::Abhaya, "perm") => Some(include_str!("../locales/en/abhaya/perm.yaml")),
        (BrandKey::Abhaya, "eb3") => Some(include_str!("../locales/en/abhaya/eb3.yaml")),
        (BrandKey::Abhaya, "eb5") => Some(include_str!("../locales/en/abhaya/eb5.yaml")),
        (BrandKey::Abhaya, "goldcard") => Some(include_str!("../locales/en/abhaya/goldcard.yaml")),
        (BrandKey::Abhaya, "marriage") => Some(include_str!("../locales/en/abhaya/marriage.yaml")),
        (BrandKey::Abhaya, "family") => Some(include_str!("../locales/en/abhaya/family.yaml")),
        (BrandKey::Abhaya, "k1") => Some(include_str!("../locales/en/abhaya/k1.yaml")),
        (BrandKey::Abhaya, "consular") => Some(include_str!("../locales/en/abhaya/consular.yaml")),
        (BrandKey::Abhaya, "rfe") => Some(include_str!("../locales/en/abhaya/rfe.yaml")),
        (BrandKey::Abhaya, "noid") => Some(include_str!("../locales/en/abhaya/noid.yaml")),
        (BrandKey::Abhaya, "services") => Some(ABHAYA_SERVICES_YAML),
        (BrandKey::Abhaya, views::locales::services::SERVICES_CATALOG_STEM) => {
            Some(ABHAYA_SERVICES_CATALOG_YAML)
        }
        (BrandKey::Signals, "home") => Some(include_str!("../locales/en/signals/home.yaml")),
        (BrandKey::GuiebShook, "home") => Some(GUIEB_SHOOK_HOME_YAML),
        (BrandKey::GuiebShook, "team") => Some(include_str!("../locales/en/guieb-shook/team.yaml")),
        (BrandKey::Cinch, "home") => Some(CINCH_HOME_YAML),
        (BrandKey::Daybridge, "home") => Some(DAYBRIDGE_HOME_YAML),
        (BrandKey::Daybridge, "services") => Some(DAYBRIDGE_SERVICES_YAML),
        (BrandKey::Neon, "litigation") => Some(NEON_LITIGATION_YAML),
        (BrandKey::Neon, "fractional-gc") => Some(NEON_FRACTIONAL_GC_YAML),
        (BrandKey::Neon, "notations") => Some(NEON_NOTATIONS_YAML),
        (BrandKey::Neon, "legal-aid") => Some(NEON_LEGAL_AID_YAML),
        (BrandKey::Neon, "lawyers") => Some(NEON_LAWYERS_YAML),
        (BrandKey::Neon, "home-marketing") => Some(NEON_HOME_MARKETING_YAML),
        (BrandKey::Neon, "gateway-delete-your-data") => Some(NEON_GATEWAY_DELETE_YOUR_DATA_YAML),
        (BrandKey::Neon, "gateway-estate-planning") => Some(NEON_GATEWAY_ESTATE_PLANNING_YAML),
        (BrandKey::Neon, "gateway-divorce") => Some(NEON_GATEWAY_DIVORCE_YAML),
        (BrandKey::Neon, views::locales::services::SERVICES_CATALOG_STEM) => {
            Some(NEON_SERVICES_CATALOG_YAML)
        }
        (BrandKey::DeleteYourData, "home") => Some(DELETE_YOUR_DATA_HOME_YAML),
        (BrandKey::DeleteYourData, "services") => Some(DELETE_YOUR_DATA_SERVICES_YAML),
        _ => None,
    }
}

/// The public team directory and individual profiles. Guieb & Shook publishes
/// the catalog; `branding` supplies the site name interpolated into it.
pub fn team(branding: &views::brand::Branding) -> views::locales::TeamCopy {
    let raw = catalog_yaml(BrandKey::GuiebShook, "team")
        .expect("invariant: Guieb & Shook publishes its team catalog");
    let interpolated = interpolate(raw, branding.firm.site_name, branding.firm_email);
    serde_yaml::from_str(&interpolated)
        .expect("invariant: navigator project gate validates the team catalog")
}
/// The free court-form catalog's copy, when the brand publishes one —
/// the brand's free-of-charge and no-outcome promises included, the
/// page-kind gate (`Y002`) the same one every other page's YAML passes.
///
/// `None` for a brand with no `free-resources` catalog; the router
/// mounts the pages only for brands with a catalog.
#[must_use]
pub fn free_resources(
    branding: &views::brand::Branding,
) -> Option<views::locales::FreeResourcesCopy> {
    let raw = catalog_yaml(branding.brand_key, "free-resources")?;
    let interpolated = interpolate(raw, branding.firm.site_name, branding.firm_email);
    Some(
        serde_yaml::from_str(&interpolated)
            .expect("invariant: navigator project gate validates the free-resources catalog"),
    )
}

/// Load one catalog file as `T`, after resolving shared copy and the mounted
/// brand.
///
/// Shared references resolve first, so a shared sentence may itself carry a
/// brand placeholder and still be filled for the brand that mounted it.
fn load<T: serde::de::DeserializeOwned>(yaml: &str, branding: &views::brand::Branding) -> T {
    let shared = views::locales::shared::resolve_references(
        yaml,
        shared_catalog(),
        branding.brand_key.as_str(),
    )
    .expect("invariant: every `{shared:…}` reference resolves; the catalog test is the gate");
    let raw = interpolate(&shared, branding.firm.site_name, branding.firm_email);
    serde_yaml::from_str(&raw).expect(
        "invariant: shipped locale YAML deserializes; navigator project gate Y002 is the gate",
    )
}

/// The brand's individual-services schedule, if it publishes one.
///
/// Resolved per brand rather than parsed once, because a catalog value may
/// carry the brand placeholders the way page copy does. Routers are built at
/// startup, so this runs a handful of times per process.
#[must_use]
pub fn services_catalog(
    branding: &views::brand::Branding,
) -> Option<views::locales::services::ServicesCatalog> {
    let yaml = catalog_yaml(
        branding.brand_key,
        views::locales::services::SERVICES_CATALOG_STEM,
    )?;
    let shared = views::locales::shared::resolve_references(
        yaml,
        shared_catalog(),
        branding.brand_key.as_str(),
    )
    .expect("invariant: every `{shared:…}` reference resolves; the catalog test is the gate");
    let raw = interpolate(&shared, branding.firm.site_name, branding.firm_email);
    Some(
        views::locales::services::ServicesCatalog::parse(&raw).expect(
            "invariant: the shipped services catalog is valid; navigator project gate Y002 is the gate",
        ),
    )
}

fn load_page<T: serde::de::DeserializeOwned>(branding: &views::brand::Branding, page: &str) -> T {
    let yaml = catalog_yaml(branding.brand_key, page).unwrap_or_else(|| {
        panic!(
            "invariant: {} publishes `{page}`; BrandKey::catalog_pages is the gate",
            branding.brand_key.as_str()
        )
    });
    load(yaml, branding)
}

/// Split a hero statement into words, marking the first `accent_words` of them.
fn hero_words(line: &HeroLine) -> Vec<webapp::litigation_page::HeroWord> {
    line.text
        .split_whitespace()
        .enumerate()
        .map(|(index, text)| webapp::litigation_page::HeroWord {
            text: text.to_string(),
            accent: index < line.accent_words,
        })
        .collect()
}

fn copy_run_to_home(run: CopyRun) -> webapp::home::CopyRun {
    webapp::home::CopyRun {
        text: run.text,
        emphasis: run.emphasis,
        href: run.href,
    }
}

fn copy_run_to_marketing(run: CopyRun) -> Run {
    Run {
        text: run.text,
        emphasis: run.emphasis,
        code: run.code,
        href: run.href,
    }
}

fn paragraphs_to_home(body: Vec<Paragraph>) -> Vec<Vec<webapp::home::CopyRun>> {
    body.into_iter()
        .map(|paragraph| paragraph.into_iter().map(copy_run_to_home).collect())
        .collect()
}

fn paragraphs_to_marketing(body: Vec<Paragraph>) -> Vec<webapp::marketing_page::Paragraph> {
    body.into_iter()
        .map(|paragraph| paragraph.into_iter().map(copy_run_to_marketing).collect())
        .collect()
}

fn provenance_mark(mark: ProvenanceMark) -> webapp::home::ProvenanceMark {
    match mark {
        ProvenanceMark::Request => webapp::home::ProvenanceMark::Request,
        ProvenanceMark::Attorney => webapp::home::ProvenanceMark::Attorney,
        ProvenanceMark::Chain => webapp::home::ProvenanceMark::Chain,
    }
}

fn provenance_to_home(copy: ProvenanceSectionCopy) -> webapp::home::ProvenanceSection {
    let ProvenanceSectionCopy {
        overline,
        heading,
        heading_accent,
        lead,
        steps,
        ledger_heading,
        ledger_caption,
        ledger,
        pillars,
        notes,
    } = copy;
    webapp::home::ProvenanceSection {
        overline,
        heading,
        heading_accent,
        lead,
        steps: steps
            .into_iter()
            .map(
                |ProvenanceStepCopy {
                     mark,
                     label,
                     detail,
                 }| webapp::home::ProvenanceStep {
                    mark: provenance_mark(mark),
                    label,
                    detail,
                },
            )
            .collect(),
        ledger_heading,
        ledger_caption,
        ledger: ledger
            .into_iter()
            .map(
                |ProvenanceLedgerRowCopy { label, status }| webapp::home::ProvenanceLedgerRow {
                    label,
                    status,
                },
            )
            .collect(),
        pillars: pillars
            .into_iter()
            .map(
                |ProvenancePillarCopy { heading, body }| webapp::home::ProvenancePillar {
                    heading,
                    body,
                },
            )
            .collect(),
        notes: paragraphs_to_home(notes),
    }
}

fn practice_mark(mark: PracticeMark) -> webapp::components::PracticeMark {
    match mark {
        PracticeMark::Scales => webapp::components::PracticeMark::Scales,
        PracticeMark::Handshake => webapp::components::PracticeMark::Handshake,
        PracticeMark::Gavel => webapp::components::PracticeMark::Gavel,
        PracticeMark::Technology => webapp::components::PracticeMark::Technology,
        PracticeMark::Helm => webapp::components::PracticeMark::Helm,
    }
}

fn page_skin(skin: PageSkin) -> webapp::marketing_page::PageSkin {
    match skin {
        PageSkin::Marketing => webapp::marketing_page::PageSkin::Marketing,
        PageSkin::Practice => webapp::marketing_page::PageSkin::Practice,
        PageSkin::Home => webapp::marketing_page::PageSkin::Home,
    }
}

/// The photo `views::assets::asset_url` resolves for a published day rate,
/// if this amount has one. `webapp` cannot resolve this itself — it also
/// compiles for the browser, where the server-only `views` crate is not
/// available — so this is the one place a whole-dollar amount becomes the
/// badge the page actually renders. An amount with no photo (any value other
/// than the four denominations the firm has published so far) renders no
/// badge at all, same as no amount.
fn resolve_day_rate(amount: Option<u16>) -> Option<DayRateBadge> {
    let amount = amount?;
    let key = match amount {
        50 => "img/fifty-dollar-bill/fifty-dollar-bill.jpg",
        10 => "img/ten-dollar-bill/ten-dollar-bill.jpg",
        5 => "img/five-dollar-bill/five-dollar-bill.jpg",
        1 => "img/one-dollar-bill/one-dollar-bill.jpg",
        _ => return None,
    };
    Some(DayRateBadge {
        amount,
        image_src: views::assets::asset_url(key),
    })
}

fn card(copy: CardCopy) -> Card {
    let logo_href = copy
        .brand
        .as_deref()
        .and_then(views::brand::BrandKey::parse)
        // A brand mark is a tracked file the app serves from `/public`; it is
        // never uploaded to the assets bucket, so `asset_url` would 404.
        .map(|key| {
            key.resolve_branding(&views::brand::DEFAULT_BRANDING)
                .firm
                .logo_href
                .to_string()
        });
    Card {
        logo_href,
        title: copy.title,
        chips: copy.chips,
        body: paragraphs_to_marketing(copy.body),
        href: copy.href,
        href_label: copy.href_label,
        cadence: copy.cadence,
        features: copy.features,
        day_rate: resolve_day_rate(copy.day_rate_bill),
    }
}

fn marketing_image(image: views::locales::StepImageCopy) -> webapp::marketing_page::StepImage {
    webapp::marketing_page::StepImage {
        src: views::assets::asset_url(&image.asset_key),
        alt: image.alt,
    }
}

fn step(copy: StepCopy) -> Step {
    Step {
        title: copy.title,
        body: paragraphs_to_marketing(copy.body),
        image: copy.image.map(marketing_image),
        price: copy.price,
        cadence: copy.cadence,
        id: copy.id,
        after: copy.after,
        details: copy.details,
    }
}

fn network_node(copy: ProjectNetworkNodeCopy) -> ProjectNetworkNode {
    ProjectNetworkNode {
        label: copy.label,
        detail: copy.detail,
    }
}

fn network_label(value: String, fallback: &str) -> String {
    if value.is_empty() {
        fallback.to_string()
    } else {
        value
    }
}

fn package_install(copy: PackageInstallCopy) -> PackageInstall {
    PackageInstall {
        heading: copy.heading,
        body: paragraphs_to_marketing(copy.body),
        commands: webapp::cli_release::HOMEBREW_COMMANDS
            .map(str::to_string)
            .to_vec(),
    }
}

fn fill_downloads(
    anchor: String,
    overline: String,
    heading: String,
    description: Option<String>,
    archive_label: String,
    package: Option<PackageInstallCopy>,
) -> Band {
    let version = webapp::cli_release::release_version();
    Band::Downloads {
        anchor,
        overline,
        heading,
        description,
        version: version.clone(),
        archive_href: webapp::cli_release::RELEASES_HREF.to_string(),
        archive_label,
        items: webapp::cli_release::PLATFORMS
            .iter()
            .map(|platform| Download {
                platform: platform.slug.to_string(),
                label: platform.label.to_string(),
                detail: platform.detail.to_string(),
                filename: webapp::cli_release::asset_filename(&version, platform),
                href: webapp::cli_release::asset_href(&version, platform),
                mark: platform.mark,
            })
            .collect(),
        package: package.map(package_install),
    }
}

/// One service, resolved for rendering: the catalog's record with its fee and
/// category label filled in.
fn service(
    catalog: &views::locales::services::ServicesCatalog,
    record: &views::locales::services::ServiceCopy,
) -> webapp::services_search::Service {
    webapp::services_search::Service {
        id: record.id.clone(),
        item: record.item.clone(),
        name: record.name.clone(),
        blurb: record.blurb.clone(),
        category: catalog.category_label(record.category).to_string(),
        audience: record.category.search_aliases().to_string(),
        includes: record.includes.clone(),
        keywords: record.keywords.clone(),
        fee: catalog.fee(record).map(str::to_string),
        period: record.period.clone(),
        members_only: record.members_only,
        state_fee: record.state_fee,
        package: catalog.package_quote(record).map(|quote| {
            webapp::services_search::ServicePackageQuote {
                members: quote.members,
            }
        }),
        plan_price: record
            .plan_price
            .as_ref()
            .map(|price| webapp::services_search::PlanPrice {
                amount: price.amount.clone(),
                plan: price.plan.clone(),
            }),
        template: record.template.clone(),
    }
}

#[allow(clippy::too_many_lines)] // One arm for each band the catalogs declare.
fn band(copy: BandCopy, catalog: Option<&views::locales::services::ServicesCatalog>) -> Band {
    match copy {
        BandCopy::Photos { items } => {
            Band::Photos(items.into_iter().map(marketing_image).collect())
        }
        BandCopy::Statement {
            heading,
            lead,
            body,
        } => Band::Statement {
            heading,
            lead,
            body: paragraphs_to_marketing(body),
        },
        BandCopy::Cards {
            anchor,
            overline,
            heading,
            description,
            items,
            pricing_style,
        } => Band::Cards {
            anchor,
            overline,
            heading,
            description,
            items: items.into_iter().map(card).collect(),
            pricing_style,
        },
        BandCopy::Video {
            anchor,
            overline,
            heading,
            description,
            label,
            asset_key,
        } => Band::Video {
            anchor,
            overline,
            heading,
            description,
            label,
            src: views::assets::asset_url(&asset_key),
        },
        BandCopy::Steps {
            anchor,
            overline,
            heading,
            description,
            items,
            on_ramp,
            tabs,
        } => steps_band(anchor, overline, heading, description, items, on_ramp, tabs),
        BandCopy::Stats {
            anchor,
            overline,
            heading,
            description,
            items,
        } => Band::Stats {
            anchor,
            overline,
            heading,
            description,
            items: items
                .into_iter()
                .map(|views::locales::StatEntryCopy { value, label, note }| {
                    webapp::components::StatEntry { value, label, note }
                })
                .collect(),
        },
        BandCopy::Testimonials {
            anchor,
            overline,
            heading,
            description,
            items,
        } => Band::Testimonials {
            anchor,
            overline,
            heading,
            description,
            items: items
                .into_iter()
                .map(
                    |views::locales::TestimonialEntryCopy { author, when, body }| {
                        TestimonialEntry { author, when, body }
                    },
                )
                .collect(),
        },
        BandCopy::ProjectNetwork {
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
        } => Band::ProjectNetwork {
            anchor,
            overline,
            heading,
            description,
            center_eyebrow: network_label(center_eyebrow, "The Project center"),
            center_heading: network_label(center_heading, "Navigator"),
            center_detail,
            left_lane_label: network_label(
                left_lane_label,
                "Project resources to the left of Navigator",
            ),
            right_lane_label: network_label(
                right_lane_label,
                "Project resources to the right of Navigator",
            ),
            left: left.into_iter().map(network_node).collect(),
            right: right.into_iter().map(network_node).collect(),
            mcp_tools,
            agentic_coding_tools,
            saas_tools,
        },
        BandCopy::Downloads {
            anchor,
            overline,
            heading,
            description,
            archive_label,
            package,
        } => fill_downloads(
            anchor,
            overline,
            heading,
            description,
            archive_label,
            package,
        ),
        BandCopy::Services {
            anchor,
            overline,
            heading,
            description,
            search_label,
            search_placeholder,
            submit_label,
            examples,
            fee_label,
            includes_label,
            package_badge,
            package_members_label,
            members_badge,
            state_fee_badge,
            empty,
            empty_help,
            clear_label,
        } => {
            let catalog = catalog.expect(
                "invariant: a page carrying a `services` band publishes a services catalog; \
                 `the_services_band_only_ships_where_a_catalog_does` is the gate",
            );
            Band::Services(Box::new(webapp::services_search::ServicesBand {
                anchor,
                overline,
                heading,
                description,
                search_label,
                search_placeholder,
                submit_label,
                examples: examples
                    .into_iter()
                    .map(|example| webapp::services_search::SearchExample {
                        label: example.label,
                        query: example.query,
                    })
                    .collect(),
                fee_label,
                includes_label,
                package_badge,
                package_members_label,
                members_badge,
                state_fee_badge,
                empty,
                empty_help,
                clear_label,
                start_label: catalog.start.label.clone(),
                start_microcopy: catalog.start.microcopy.clone(),
                services: catalog
                    .services
                    .iter()
                    .map(|record| service(catalog, record))
                    .collect(),
            }))
        }
        BandCopy::Cta {
            heading,
            body,
            body_runs,
            email,
            action,
        } => Band::Cta {
            heading,
            body,
            body_runs: body_runs.into_iter().map(copy_run_to_marketing).collect(),
            email,
            action: action.map(|HeroCtaCopy { href, label }| HeroCta { href, label }),
        },
    }
}

fn steps_band(
    anchor: String,
    overline: String,
    heading: String,
    description: Option<String>,
    items: Vec<StepCopy>,
    on_ramp: Option<views::locales::OnRampCopy>,
    tabs: Vec<views::locales::StepsTabCopy>,
) -> Band {
    Band::Steps {
        anchor,
        overline,
        heading,
        description,
        items: items.into_iter().map(step).collect(),
        tabs: tabs
            .into_iter()
            .map(|tab| webapp::marketing_page::StepsTab {
                label: tab.label,
                items: tab.items.into_iter().map(step).collect(),
            })
            .collect(),
        on_ramp: on_ramp.map(|ramp| webapp::marketing_page::OnRamp {
            title: ramp.title,
            lead: paragraphs_to_marketing(ramp.lead),
            entries: ramp
                .entries
                .into_iter()
                .map(|entry| webapp::marketing_page::OnRampEntry {
                    label: entry.label,
                    href: entry.href,
                })
                .collect(),
            safety: ramp.safety,
        }),
    }
}

fn marketing_page(
    copy: MarketingPageCopy,
    catalog: Option<&views::locales::services::ServicesCatalog>,
    branding: &views::brand::Branding,
) -> PageContent {
    PageContent {
        head_title: copy.head_title,
        meta_description: copy.meta_description,
        og_description: copy.og_description,
        title: copy.title,
        hero_mark: copy.hero_mark.map(practice_mark),
        hero_artwork: copy.hero_artwork,
        tagline: copy.tagline,
        hero_lines: copy.hero_lines.iter().map(hero_words).collect(),
        hero_lead: copy.hero_lead,
        hero_lead_runs: copy
            .hero_lead_runs
            .into_iter()
            .map(copy_run_to_marketing)
            .collect(),
        hero_cta: copy
            .hero_cta
            .map(|HeroCtaCopy { href, label }| HeroCta { href, label }),
        skin: page_skin(copy.skin),
        bands: copy
            .bands
            .into_iter()
            .map(|copy| band(copy, catalog))
            .collect(),
        lead_capture: lead_capture(branding),
    }
}

pub(crate) fn signals_home(
    branding: &views::brand::Branding,
) -> webapp::home::signals::SignalsCopy {
    load_page(branding, "home")
}

/// Resolve the shared consent language for the mounted brand. The marketing
/// page constructors replace this default with the request's brand copy below;
/// the helper is kept at the same catalog boundary as the page readers.
pub fn lead_capture(branding: &views::brand::Branding) -> LeadCaptureCopy {
    let copy = |key: &str| {
        let raw = shared_catalog()
            .lookup(branding.brand_key.as_str(), key)
            .unwrap_or_else(|| panic!("invariant: shared lead key `{key}` is present"));
        interpolate(raw, branding.firm.site_name, branding.firm_email)
    };
    LeadCaptureCopy {
        consent_sentence: copy("lead.consent"),
        phone_helper: copy("lead.phone_helper"),
        sms_label: copy("lead.sms_label"),
        call_label: copy("lead.call_label"),
    }
}

/// Resolve the world page's published copy and runtime assets.
#[must_use]
pub(crate) fn world(branding: &views::brand::Branding) -> webapp::world_page::WorldContent {
    let copy = |key: &str| {
        let raw = shared_catalog()
            .lookup(branding.brand_key.as_str(), key)
            .expect("invariant: the world keys are present in shared.yaml");
        interpolate(raw, branding.firm.site_name, branding.firm_email)
    };
    webapp::world_page::WorldContent {
        head_title: format!("{} | World", branding.firm.site_name),
        meta_description: copy("world.description"),
        intro: copy("world.intro"),
        page_title: "World".to_string(),
        aster_asset_href: views::assets::asset_url(views::assets::ASTER_BOARD_KEY),
        country_names: webapp::world_page::country_names(),
    }
}

/// The lifetime estate offer, mapped from the catalog onto the page type.
///
/// `webapp::home::EstateContent` mirrors `views::locales::EstateCopy` because
/// `views` is server-gated and the page type is compiled for the wasm client
/// too, so this is the seam that carries one onto the other.
fn estate_content(
    copy: views::locales::EstateCopy,
    branding: &views::brand::Branding,
) -> webapp::home::EstateContent {
    let services = legal_services(branding);
    webapp::home::EstateContent {
        process_link: copy.process_link,
        booking_label: copy.booking_label,
        services: services.bands,
        operator_name: branding.firm.legal_entity.to_string(),
        plan_label: copy.plan_label,
        plan_description: copy.plan_description,
        features: copy.features,
        fee_note: copy.fee_note,
        video_updates_label: copy.video_updates_label,
        video_updates_body: copy.video_updates_body,
        video_updates_blog_label: copy.video_updates_blog_label,
        testimonials_label: copy.testimonials_label,
        video_label: copy.video_label,
        // The catalog authors the object key; the page needs the URL it
        // resolves to in this deployment.
        video_src: views::assets::asset_url(&copy.video_src),
        photos: views::assets::VESTA_PHOTOS
            .iter()
            .map(|(key, alt)| [views::assets::asset_url(key), (*alt).to_owned()])
            .collect(),
        astrology_label: copy.astrology_label,
        astrology_heading: copy.astrology_heading,
        astrology_body: copy.astrology_body,
        astrology_chart_link: copy.astrology_chart_link,
        cosmos_label: copy.cosmos_label,
        cosmos_note: copy.cosmos_note,
        aster_name: copy.aster_name,
        aster_image: views::assets::asset_url(views::assets::ASTER_BOARD_KEY),
        aster_description: copy.aster_description,
        cosmos_themes: copy.cosmos_themes,
        process_label: copy.process_label,
        process_heading: copy.process_heading,
        steps: copy.steps,
        closing_heading: copy.closing_heading,
        closing_body: copy.closing_body,
    }
}

/// Sibling-practice cards with each destination resolved to its production home
/// through [`sibling_practice_href`]. A card naming a brand that is not live, or a slug the registry does not know, is dropped rather
/// than published with a dead link.
fn sibling_practices(
    copies: Vec<views::locales::SiblingPracticeCopy>,
) -> Vec<webapp::home::SiblingPractice> {
    copies
        .into_iter()
        .filter_map(|copy| {
            let key = views::brand::BrandKey::parse(&copy.brand)?;
            let href = sibling_practice_href(key)?;
            let href = if copy.path.is_empty() {
                href
            } else {
                format!("{href}{}", copy.path)
            };
            Some(webapp::home::SiblingPractice {
                eyebrow: copy.eyebrow,
                heading: copy.heading,
                body: copy.body,
                cta_label: copy.cta_label,
                href,
                note: copy.note,
                sources: copy.sources,
            })
        })
        .collect()
}

fn privacy_content(copy: views::locales::PrivacyCopy) -> webapp::home::PrivacyContent {
    webapp::home::PrivacyContent {
        eyebrow: copy.eyebrow,
        price: copy.price,
        price_term: copy.price_term,
        annual_price: copy.annual_price,
        annual_term: copy.annual_term,
        monthly_label: copy.monthly_label,
        annual_label: copy.annual_label,
        household_note: copy.household_note,
        annual_household_note: copy.annual_household_note,
        offer_note: copy.offer_note,
        gift_link: copy.gift_link,
        benefits_heading: copy.benefits_heading,
        record_label: copy.record_label,
        record_heading: copy.record_heading,
        record_body: copy.record_body,
        gift_heading: copy.gift_heading,
        gift_body: copy.gift_body,
        gift_cta: copy.gift_cta,
        gift_card_label: copy.gift_card_label,
        gift_card_term: copy.gift_card_term,
        closing_heading: copy.closing_heading,
        benefits: copy.benefits,
        sibling_practices: sibling_practices(copy.sibling_practices),
    }
}

pub(crate) fn daybridge_testimonial_invitation(
    branding: &views::brand::Branding,
) -> Option<String> {
    if branding.brand_key != BrandKey::Daybridge {
        return None;
    }
    let copy: HomeCopy = load_page(branding, "home");
    copy.daybridge
        .map(|daybridge| daybridge.testimonial_invitation)
}

fn daybridge_content(
    copy: views::locales::DaybridgeCopy,
    branding: &views::brand::Branding,
) -> webapp::home::DaybridgeContent {
    webapp::home::DaybridgeContent {
        bands: legal_services(branding).bands,
        operator_name: branding.firm.legal_entity.to_string(),
        booking_href: branding.consultation_url.to_string(),
        booking_label: copy.booking_label,
        next_step_heading: copy.next_step_heading,
        next_step_body: copy.next_step_body,
        signup_label: copy.signup_label,
        signin_label: copy.signin_label,
        sibling_practices: sibling_practices(copy.sibling_practices),
    }
}

/// Resolve the compliance home and where its booking links lead.
fn compliance_content(
    copy: views::locales::ComplianceCopy,
    branding: &views::brand::Branding,
) -> webapp::home::ComplianceContent {
    let result = |copy: views::locales::FitResultCopy| webapp::home::FitResult {
        title: copy.title,
        body: copy.body,
    };
    let fit = copy.fit;
    webapp::home::ComplianceContent {
        price: copy.price,
        fit_label: copy.fit_label,
        booking_href: branding.consultation_url.to_string(),
        booking_label: copy.booking_label,
        hero_alt: copy.hero_alt,
        hero_labels: copy.hero_labels,
        frameworks_heading: copy.frameworks_heading,
        frameworks: copy.frameworks,
        auditor_note: copy.auditor_note,
        fit: webapp::home::FitCheckContent {
            heading: fit.heading,
            body: fit.body,
            questions: fit
                .questions
                .into_iter()
                .map(|question| webapp::home::FitQuestion {
                    legend: question.legend,
                    options: question.options,
                    decisive: question.decisive,
                })
                .collect(),
            start: result(fit.start),
            remaining: result(fit.remaining),
            good: result(fit.good),
            possible: result(fit.possible),
            unlikely: result(fit.unlikely),
        },
        testimonials_heading: copy.testimonials_heading,
        testimonials_invitation: copy.testimonials_invitation,
        counsel: webapp::home::SiblingPractice {
            eyebrow: copy.counsel.eyebrow,
            heading: copy.counsel.heading,
            body: copy.counsel.body,
            cta_label: copy.counsel.cta_label,
            href: format!(
                "{}/practice/corporate-governance",
                BrandKey::GuiebShook.public_home_href()
            ),
            ..Default::default()
        },
        cloud: webapp::home::CloudContent {
            alt: copy.cloud.alt,
            sources: copy.cloud.sources,
            target: copy.cloud.target,
            caption: copy.cloud.caption,
        },
        closing_heading: copy.closing_heading,
        closing_body: copy.closing_body,
    }
}

fn practice_link(copy: PracticeLinkCopy) -> webapp::home::PracticeLink {
    webapp::home::PracticeLink {
        mark: practice_mark(copy.mark),
        heading: copy.heading,
        body: copy.body,
        href: copy.href,
        logo_href: String::new(),
        font_family: String::new(),
        primary_color: String::new(),
    }
}

/// A sibling practice's production home, when it has one.
///
/// `None` while the practice is held out of launch, because
/// `portal::canonical_host` refuses its hosts and the link would land a
/// reader on a `404`. Staging links the production home too: it serves only
/// `views::brand::STAGING_HOST`.
fn sibling_practice_href(key: views::brand::BrandKey) -> Option<String> {
    key.is_live().then(|| key.public_home_href())
}

/// The firm home page, resolved from this brand's `home.yaml`.
pub fn home(branding: &views::brand::Branding) -> webapp::home::HomeContent {
    home_for_host(branding)
}

fn signup_prompt(branding: &views::brand::Branding) -> webapp::home::SignupPromptCopy {
    let word = |key| {
        shared_catalog()
            .lookup(branding.brand_key.as_str(), key)
            .unwrap_or_default()
            .to_owned()
    };
    webapp::home::SignupPromptCopy {
        title: word("signup.title"),
        body: word("signup.body"),
        action: word("signup.action"),
        notice: word("signup.notice"),
    }
}

/// The firm home page, with cross-brand links to each practice's production home.
pub fn home_for_host(branding: &views::brand::Branding) -> webapp::home::HomeContent {
    let copy: HomeCopy = load_page(branding, "home");
    webapp::home::HomeContent {
        path: String::new(),
        marketing_page: None,
        service_bands: if branding.brand_key == BrandKey::Abhaya {
            legal_services(branding).bands
        } else {
            Vec::new()
        },
        service_query: String::new(),
        head_title: copy.head_title,
        meta_description: copy.meta_description,
        og_description: copy.og_description,
        heading: copy.heading,
        tagline: copy.tagline,
        lead: copy.lead,
        contact_href: match branding.brand_key {
            BrandKey::Daybridge | BrandKey::Vesta => "/contact".to_string(),
            _ => branding.consultation_url.to_string(),
        },
        contact_label: copy.contact_label,
        // Filled from the request's chrome at render.
        phone: String::new(),
        signals: (branding.brand_key == BrandKey::Signals).then(|| signals_home(branding)),
        signup: (!matches!(
            branding.brand_key,
            BrandKey::Daybridge | BrandKey::Vesta | BrandKey::Cinch | BrandKey::Signals
        ))
        .then(|| signup_prompt(branding)),
        lead_heading: copy.lead_heading,
        lead_intro: copy.lead_intro,
        photo: copy.photo.map(|photo| webapp::home::HomePhoto {
            src: views::assets::asset_url(&photo.src),
            alt: photo.alt,
            caption: photo.caption,
        }),
        service: copy.service.map(|ServiceSectionCopy { heading, body }| {
            webapp::home::ServiceSection {
                heading,
                body: paragraphs_to_home(body),
            }
        }),
        practices_heading: copy.practices_heading,
        practices: copy.practices.into_iter().map(practice_link).collect(),
        provenance: copy.provenance.map(provenance_to_home),
        company: copy.company.map(|copy| webapp::home::CompanyContent {
            principles: copy.principles,
            services_heading: copy.services_heading,
            services_note: copy.services_note,
            services_link: copy.services_link,
            services: copy.services,
            community_heading: copy.community_heading,
            community_body: copy.community_body,
            community_links: copy.community_links,
            booking_href: copy.booking_href,
            pricing_link: copy.pricing_link,
            retainer_note: copy.retainer_note,
            retainer_amount: copy.retainer_amount,
            simulator_heading: copy.simulator_heading,
            simulator_body: copy.simulator_body,
            simulator_days_label: copy.simulator_days_label,
            simulator_plan_label: copy.simulator_plan_label,
            simulator_contract_label: copy.simulator_contract_label,
            simulator_total_label: copy.simulator_total_label,
            simulator_note: copy.simulator_note,
            packages: copy.packages,
            pricing_heading: copy.pricing_heading,
            video_label: copy.video_label,
            video_src: views::assets::asset_url(views::assets::HOME_PRESENTATION_KEY),
            membership_label: copy.membership_label,
            membership_prefix: copy.membership_prefix,
            membership_price: copy.membership_price,
            membership_unit: copy.membership_unit,
            membership_body: copy.membership_body,
            membership_features: copy.membership_features,
            page_note: copy.page_note,
            drafting_heading: copy.drafting_heading,
            drafting_packages: copy.drafting_packages,
            closing_heading: copy.closing_heading,
            closing_body: copy.closing_body,
            litigation_heading: copy.litigation_heading,
            litigation_link: copy.litigation_link,
            litigation_price: copy.litigation_price,
            litigation_unit: copy.litigation_unit,
            litigation_body: copy.litigation_body,
            litigation_note: copy.litigation_note,
            navigator_heading: copy.navigator_heading,
            navigator_body: copy.navigator_body,
            navigator_link: copy.navigator_link,
        }),
        bare: None,
        estate: copy.estate.map(|estate| estate_content(estate, branding)),
        privacy: copy.privacy.map(privacy_content),
        daybridge: copy
            .daybridge
            .map(|daybridge| daybridge_content(daybridge, branding)),
        compliance: copy.compliance.map(|c| compliance_content(c, branding)),
    }
}

/// The `/disputes` page, resolved from this brand's `litigation.yaml`.
pub fn litigation(branding: &views::brand::Branding) -> webapp::litigation_page::LitigationContent {
    let copy: LitigationCopy = load_page(branding, "litigation");
    webapp::litigation_page::LitigationContent {
        head_title: copy.head_title,
        meta_description: copy.meta_description,
        og_description: copy.og_description,
        eyebrow: copy.eyebrow,
        heading: hero_words(&copy.heading),
        lead: copy.lead,
        cta_href: branding.consultation_url.to_string(),
        cta_label: copy.cta_label,
        body: paragraphs_to_home(copy.body),
    }
}

/// The authored Business plan copy, resolved from this brand's
/// `fractional-gc.yaml`. Parked: `/business` serves the retainer-simulator
/// page from `home.yaml` instead.
#[allow(dead_code)]
pub fn fractional_gc(
    branding: &views::brand::Branding,
) -> webapp::transactional_page::TransactionalContent {
    let copy: TransactionalCopy = load_page(branding, "fractional-gc");
    webapp::transactional_page::TransactionalContent {
        head_title: copy.head_title,
        meta_description: copy.meta_description,
        og_description: copy.og_description,
        eyebrow: copy.eyebrow,
        heading: hero_words(&copy.heading),
        lead: copy.lead,
        cta_href: branding.consultation_url.to_string(),
        cta_label: copy.cta_label,
        virtues: copy
            .virtues
            .into_iter()
            .map(|VirtueCopy { word, body }| webapp::transactional_page::Virtue { word, body })
            .collect(),
        fee_heading: copy.fee_heading,
        fee_body: copy.fee_body,
        pricing: copy
            .pricing
            .into_iter()
            .map(
                |PricingCardCopy {
                     title,
                     price,
                     cadence,
                     blurb,
                     features,
                     day_rate_bill,
                 }| webapp::transactional_page::PricingOffer {
                    title,
                    price,
                    cadence,
                    blurb,
                    features,
                    day_rate: resolve_day_rate(day_rate_bill),
                },
            )
            .collect(),
        closing_heading: copy.closing_heading,
        closing_body: copy.closing_body,
        closing_email: copy.closing_email,
    }
}

/// `/legal-aid`, from this brand's `legal-aid.yaml`.
pub fn legal_aid(branding: &views::brand::Branding) -> PageContent {
    marketing_page(load_page(branding, "legal-aid"), None, branding)
}

/// `/lawyers`, from this brand's `lawyers.yaml`.
pub fn lawyers(branding: &views::brand::Branding) -> PageContent {
    marketing_page(load_page(branding, "lawyers"), None, branding)
}

/// The practice homepage's service bands from the catalog.
pub fn legal_services(branding: &views::brand::Branding) -> PageContent {
    marketing_page(
        load_page(branding, "services"),
        services_catalog(branding).as_ref(),
        branding,
    )
}

/// Vesta's guidance for trustees and personal representatives.
pub(crate) fn probate(branding: &views::brand::Branding) -> PageContent {
    marketing_page(load_page(branding, "probate"), None, branding)
}

/// One Abhaya petition service and its flat fee.
pub(crate) fn petition(branding: &views::brand::Branding, stem: &str) -> PageContent {
    marketing_page(load_page(branding, stem), None, branding)
}

/// Resolve the private invitation's audience and price after parsing the catalog.
pub(crate) fn private_estate_plan() -> PageContent {
    let branding = &views::brand::VESTA_BRANDING;
    marketing_page(
        load(
            include_str!("../locales/en/vesta/private-estate-plan.yaml"),
            branding,
        ),
        None,
        branding,
    )
}

/// The Apple invitation. Its fee is deployment configuration; without one the
/// page promises the fee in writing instead of naming a number.
pub(crate) fn apple_estate_plan(fee_dollars: Option<u32>) -> PageContent {
    let branding = &views::brand::VESTA_BRANDING;
    let mut copy: MarketingPageCopy = load(
        include_str!("../locales/en/vesta/apple-estate-plan.yaml"),
        branding,
    );
    let fee = fee_dollars.map_or_else(
        || "a flat fee we confirm in writing".to_string(),
        |fee| format!("${fee} plus any applicable filing fees"),
    );
    copy.hero_lead = format!(
        "If you work at Apple now or worked there before, a trust and estate plan for one person costs {fee}. {}",
        copy.hero_lead
    );
    marketing_page(copy, None, branding)
}

/// A Neon gateway page, whose call to action opens the practice's own site
/// when the practice registry names one.
fn practice_gateway(
    branding: &views::brand::Branding,
    page: &str,
    practice: views::brand::BrandKey,
) -> PageContent {
    let mut content = marketing_page(load_page(branding, page), None, branding);
    content.hero_cta = content.hero_cta.map(|HeroCta { href, label }| HeroCta {
        href: sibling_practice_href(practice).unwrap_or(href),
        label,
    });
    content
}

/// Neon's privacy gateway resolves its destination through the practice registry.
pub fn delete_your_data_gateway(branding: &views::brand::Branding) -> PageContent {
    let practice = views::brand::BrandKey::DeleteYourData;
    practice_gateway(branding, "gateway-delete-your-data", practice)
}

/// Neon's home is the consumer Navigator page, from `home-marketing.yaml`.
pub fn neon_home(branding: &views::brand::Branding) -> PageContent {
    marketing_page(load_page(branding, "home-marketing"), None, branding)
}

/// `/estate-planning` — Neon's own gateway page naming Vesta Estate Planning
/// as the destination for estate-planning work.
pub fn estate_planning_gateway(branding: &views::brand::Branding) -> PageContent {
    practice_gateway(
        branding,
        "gateway-estate-planning",
        views::brand::BrandKey::Vesta,
    )
}

/// `/divorce` — Neon's own gateway page naming Daybridge Divorce as the
/// destination for divorce representation.
pub fn divorce_gateway(branding: &views::brand::Branding) -> PageContent {
    practice_gateway(
        branding,
        "gateway-divorce",
        views::brand::BrandKey::Daybridge,
    )
}

/// The public notation format explanation, loaded from the English catalog.
pub(crate) fn notations_content() -> PageContent {
    let branding = &views::brand::DEFAULT_BRANDING;
    marketing_page(load_page(branding, "notations"), None, branding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use views::brand::BrandKey;
    use views::locales::parse_locale_file;
    use webapp::marketing_page::Band as RenderedBand;

    #[test]
    #[should_panic(expected = "invariant: vesta publishes `gateway-divorce`")]
    fn a_page_a_brand_does_not_publish_names_the_brand_and_the_page() {
        super::divorce_gateway(&views::brand::VESTA_BRANDING);
    }

    #[test]
    fn authored_marks_and_skins_render_as_themselves() {
        assert!(matches!(
            practice_mark(PracticeMark::Technology),
            webapp::components::PracticeMark::Technology
        ));
        assert!(matches!(
            page_skin(PageSkin::Home),
            webapp::marketing_page::PageSkin::Home
        ));
    }

    #[test]
    fn only_a_published_bill_denomination_earns_a_day_rate_badge() {
        for (amount, photo) in [(50, "fifty"), (10, "ten"), (5, "five"), (1, "one")] {
            let badge = resolve_day_rate(Some(amount)).expect("published denomination");
            assert_eq!(badge.amount, amount);
            assert!(
                badge.image_src.contains(&format!("{photo}-dollar-bill")),
                "{}",
                badge.image_src
            );
        }
        assert!(resolve_day_rate(Some(20)).is_none());
        assert!(resolve_day_rate(None).is_none());
    }

    #[test]
    fn contact_first_homepages_skip_the_signup_prompt() {
        for key in views::brand::BrandKey::ALL {
            let content = home(key.resolve_branding(&views::brand::DEFAULT_BRANDING));
            assert_eq!(
                content.signup.is_none(),
                matches!(
                    key,
                    BrandKey::Daybridge | BrandKey::Vesta | BrandKey::Cinch | BrandKey::Signals
                ),
                "{key:?}"
            );
        }
    }

    #[test]
    fn neon_home_has_an_architectural_photo() {
        let content = home(&views::brand::DEFAULT_BRANDING);
        let photo = content.photo.expect("a catalogued photograph");
        assert!(photo.src.contains("img/architecture/"));
        assert!(!photo.alt.is_empty());
    }

    #[test]
    fn every_catalog_head_title_reads_brand_pipe_page() {
        for &key in BrandKey::ALL {
            for &page in key.catalog_pages() {
                let Some(yaml) = catalog_yaml(key, page) else {
                    continue;
                };
                let value: serde_yaml::Value = serde_yaml::from_str(yaml).expect("catalog parses");
                let Some(title) = value.get("head_title").and_then(serde_yaml::Value::as_str)
                else {
                    continue;
                };
                let key_name = key.as_str();
                let page_name = title.strip_prefix("{site_name} | ");
                assert!(
                    page_name.is_some(),
                    "{key_name}/{page}.yaml head_title {title:?} must read `{{site_name}} | Page`"
                );
                let page_name = page_name.unwrap_or_default();
                assert!(
                    !page_name.trim().is_empty() && !page_name.contains("{site_name}"),
                    "{key_name}/{page}.yaml head_title {title:?} names the page once, after the brand",
                );
            }
        }
    }

    /// A page's YAML `og_description` reaches the rendered content, and a page
    /// without one leaves it unset so the preview falls back to
    /// `meta_description`.
    #[test]
    fn og_description_is_settable_in_yaml() {
        let yaml = "head_title: \"{site_name} | Disputes\"\nmeta_description: Search line.\nog_description: Share line for {site_name}.\ntitle: Disputes\n";
        let page: PageContent = marketing_page(
            load(yaml, &views::brand::DEFAULT_BRANDING),
            None,
            &views::brand::DEFAULT_BRANDING,
        );
        assert_eq!(
            page.og_description.as_deref(),
            Some(format!("Share line for {}.", views::brand::FIRM_BRAND.site_name).as_str())
        );
        assert_eq!(home(&views::brand::DEFAULT_BRANDING).og_description, None);
    }

    #[test]
    fn home_company_contract_publishes_setup_and_daily_prices() {
        let copy: serde_yaml::Value = serde_yaml::from_str(NEON_HOME_YAML).unwrap();
        let company = &copy["company"];
        assert_eq!(company["membership_prefix"].as_str(), Some("From"));
        assert_eq!(company["membership_price"].as_str(), Some("$50"));
        assert_eq!(company["membership_unit"].as_str(), Some("/ day"));
        assert!(!company["membership_body"]
            .as_str()
            .unwrap()
            .contains("$50/day"));
        assert!(company["membership_body"]
            .as_str()
            .unwrap()
            .contains("Additional flat fees may apply and are quoted in the engagement letter."));
        assert!(
            company["express_price"].is_null(),
            "expedited reviews are retired"
        );
        assert_eq!(company["drafting_packages"][0][0].as_str(), Some("/ once"));
        assert_eq!(company["drafting_packages"][0][1].as_str(), Some("$5,000"));
        assert_eq!(
            company["drafting_packages"].as_sequence().map(Vec::len),
            Some(1)
        );
        assert!(company["retainer_note"]
            .as_str()
            .unwrap()
            .contains("$10,000"));
    }

    #[test]
    fn fractional_gc_copy_qualifies_the_daily_starting_price_and_extra_fees() {
        let copy: serde_yaml::Value = serde_yaml::from_str(NEON_FRACTIONAL_GC_YAML).unwrap();
        let body = copy["fee_body"].as_str().unwrap();
        assert!(body.contains("starts at $50/day"));
        assert!(body
            .contains("Additional flat fees may apply and are quoted in the engagement letter."));
        assert!(body.contains("$10,000 minimum retainer"));
        assert!(body.contains("Notations begin at $100"));
    }

    /// The shipped shared catalog is the contract both repositories consume.
    /// If it stops parsing, the export the other repository pins stops being
    /// producible — so this fails here rather than in the exporter.
    #[test]
    fn shared_catalog_is_valid() {
        let catalog = shared_catalog();
        assert_eq!(
            catalog.catalog_version,
            views::locales::shared::SUPPORTED_CATALOG_VERSION
        );
        for key in views::locales::shared::REQUIRED_KEYS {
            assert!(
                catalog.lookup(BrandKey::Neon.as_str(), key).is_some(),
                "the shared catalog must publish `{key}`"
            );
        }
    }

    /// Every `{shared:…}` a shipped page references must name a key the
    /// catalog defines, for every brand that publishes that page. An
    /// unresolved reference would otherwise reach a reader as a brace.
    #[test]
    fn every_shared_reference_a_shipped_page_makes_resolves() {
        let catalog = shared_catalog();
        for key in BrandKey::ALL {
            for page in key.catalog_pages() {
                let yaml = catalog_yaml(*key, page).expect("shipped catalog");
                for referenced in views::locales::shared::referenced_keys(yaml) {
                    let key_name = key.as_str();
                    assert!(
                        catalog.lookup(key.as_str(), &referenced).is_some(),
                        "{key_name} `{page}` references `{referenced}`, which the shared catalog does not define",
                    );
                }
                views::locales::shared::resolve_references(yaml, catalog, key.as_str())
                    .unwrap_or_else(|err| panic!("{} `{page}`: {err}", key.as_str()));
            }
        }
    }

    /// The shared catalog is not decoration: the pages that reference it must
    /// actually be the ones that carry the duplicated sentences.
    #[test]
    fn shared_copy_is_consumed_by_pages_or_the_exported_home_contract() {
        let mut referenced: std::collections::BTreeSet<String> = BrandKey::ALL
            .iter()
            .flat_map(|key| {
                key.catalog_pages()
                    .iter()
                    .filter_map(|page| catalog_yaml(*key, page))
                    .flat_map(views::locales::shared::referenced_keys)
            })
            .collect();
        // Lead copy is consumed by the shared form component rather than a
        // page YAML document, so account for that typed catalog reader here.
        referenced.extend([
            "lead.consent".to_string(),
            "lead.phone_helper".to_string(),
            "lead.sms_label".to_string(),
            "lead.call_label".to_string(),
        ]);
        // Account and Assistant Chat copy is read directly by the shared SSR components.
        referenced.extend(
            [
                "assistant_chat.deletes_on",
                "assistant_chat.disclaimer",
                "assistant_chat.retention",
                "signup.title",
                "signup.body",
                "signup.action",
                "signup.notice",
                "signup.password_label",
                "signup.existing",
                "signup.invalid",
                "signup.rejected",
                "signup.signin_required",
                "signup.age_label",
                "signup.age_continue",
                "signup.age_blocked",
                "world.description",
                "world.intro",
            ]
            .into_iter()
            .map(str::to_owned),
        );
        // The versioned `home.*` keys stay required by the shared contract
        // although no page references them: Neon's company offer is authored
        // in its own home catalog.
        for key in shared_catalog()
            .keys()
            .into_iter()
            .filter(|key| !key.starts_with("home."))
        {
            assert!(
                referenced.contains(key),
                "`{key}` is authored in the shared catalog but no page reads it"
            );
        }
    }

    /// Every registry key ships every catalog page it declares, and each file
    /// deserializes as that page. A missing file fails here, not at first request.
    #[test]
    fn every_registry_key_has_every_required_catalog_file() {
        for key in BrandKey::ALL {
            for page in key.catalog_pages() {
                let key_name = key.as_str();
                let yaml = catalog_yaml(*key, page);
                assert!(
                    yaml.is_some(),
                    "{key_name} is missing locales/en/{key_name}/{page}.yaml"
                );
                let parsed = parse_locale_file(page, yaml.unwrap_or_default());
                assert!(parsed.is_ok(), "{key_name} `{page}`: {:?}", parsed.err());
            }
        }
    }

    /// The band a brand declares in its `services.yaml` and the catalog file
    /// beside it must agree. A `kind: services` band with no catalog panics at
    /// router build; a catalog nothing renders is a file nobody reads.
    #[test]
    fn the_services_band_only_ships_where_a_catalog_does() {
        for key in BrandKey::ALL {
            if !key.catalog_pages().contains(&"services") {
                continue;
            }
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            let declares_band = catalog_yaml(*key, "services")
                .expect("a brand shipping `services` ships the file")
                .contains("kind: services");
            let key_name = key.as_str();
            assert_eq!(
                declares_band,
                services_catalog(branding).is_some(),
                "{key_name}: a `kind: services` band and a services catalog ship together",
            );
        }
    }

    #[test]
    fn daybridge_pricing_has_two_entry_points_that_can_reach_final_judgment() {
        let page = home(&views::brand::DAYBRIDGE_BRANDING)
            .daybridge
            .expect("Daybridge home content");
        let stages = page
            .bands
            .iter()
            .find_map(|band| match band {
                RenderedBand::Steps { anchor, items, .. } if anchor == "prices" => Some(items),
                _ => None,
            })
            .expect("Daybridge publishes its pricing stages");
        let entry_points: Vec<_> = stages
            .iter()
            .filter(|stage| stage.id.is_some() && stage.after.is_empty())
            .map(|stage| stage.title.as_str())
            .collect();
        assert_eq!(entry_points, ["Uncontested", "Contested"]);

        let follows = |id: &str, predecessor: &str| {
            stages.iter().any(|stage| {
                stage.id.as_deref() == Some(id)
                    && stage.after.iter().any(|from| from == predecessor)
            })
        };
        assert!(follows("judgment", "uncontested"));
        assert!(follows("settle", "contested"));
        assert!(follows("judgment", "settle"));
    }

    /// Abhaya's homepage renders its filings directory from the catalog
    /// with quotes on the separate eligibility flowchart.
    #[test]
    fn abhaya_keeps_the_filings_directory_available_beside_the_flowchart() {
        let branding = &views::brand::ABHAYA_BRANDING;
        let catalog = services_catalog(branding).expect("Abhaya ships a catalog");
        assert!(!catalog.priced, "the filings directory has no fees");
        let content = legal_services(branding);
        let band = content
            .bands
            .iter()
            .find_map(RenderedBand::services)
            .expect("the Abhaya homepage renders its services band");
        assert_eq!(band.services.len(), catalog.services.len());
        assert!(band.services.iter().all(|service| service.fee.is_none()));

        let service = |id: &str| {
            band.services
                .iter()
                .find(|service| service.id == id)
                .unwrap_or_else(|| panic!("{id} renders"))
        };
        assert_eq!(service("o1-new").category, "Work visas");
        assert_eq!(service("eb2-niw").category, "Green cards");
        // Immigration work never includes what USCIS or the State Department
        // charges, so every card still carries the government-fee badge.
        assert!(band.services.iter().all(|service| service.state_fee));
        assert!(service("ead-renewal").matches("work permit"));
    }

    /// Brand placeholders become the mounted site name and inbox.
    #[test]
    fn home_catalog_names_the_mounted_brand() {
        let content = home(&views::brand::DEFAULT_BRANDING);
        assert!(content
            .head_title
            .contains(views::brand::FIRM_BRAND.site_name));
        assert_eq!(content.contact_href, views::brand::consultation_url());
        assert_eq!(content.heading, "Keep building.");
        assert!(content.company.is_some());
        assert!(content.practices.is_empty());
    }

    #[test]
    fn abhaya_photo_uses_the_asset_checked_before_deployment() {
        let branding = BrandKey::Abhaya.resolve_branding(&views::brand::DEFAULT_BRANDING);
        let photo = home(branding).photo.expect("Abhaya home photograph");
        assert_eq!(
            photo.src,
            views::assets::asset_url(views::assets::ABHAYA_COMMUNITY_PHOTO_KEY)
        );
        assert!(!photo.alt.is_empty());
        assert!(!photo.caption.is_empty());
    }

    #[test]
    fn firm_brand_consultation_actions_use_the_configured_contact_door() {
        for key in [BrandKey::Neon, BrandKey::DeleteYourData, BrandKey::Abhaya] {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            let content = home(branding);
            assert_eq!(content.contact_href, branding.consultation_url, "{key:?}");
            assert_eq!(
                content.contact_label,
                if key == BrandKey::DeleteYourData {
                    "Get privacy protection"
                } else {
                    "Book Consultation"
                },
                "{key:?}"
            );
        }

        let branding = BrandKey::Abhaya.resolve_branding(&views::brand::DEFAULT_BRANDING);
        let services = legal_services(branding);
        let closing = services
            .bands
            .iter()
            .find_map(|band| match band {
                Band::Cta { action, .. } => action.as_ref(),
                _ => None,
            })
            .expect("closing booking action");
        assert_eq!(closing.href, branding.consultation_url);
        assert_eq!(closing.label, "Book Consultation");

        let cta = services.hero_cta.expect("services hero CTA");
        assert_eq!(cta.href, branding.consultation_url);
        assert_eq!(cta.label, "Book Consultation");

        for key in [BrandKey::Vesta, BrandKey::Daybridge] {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            let content = home(branding);
            assert_eq!(content.contact_href, "/contact", "{key:?}");
            assert_eq!(content.contact_label, "Contact us to learn more", "{key:?}");
            if let Some(daybridge) = content.daybridge {
                assert_eq!(daybridge.booking_href, branding.consultation_url);
            }
        }
        for key in [BrandKey::Vesta, BrandKey::Abhaya, BrandKey::Daybridge] {
            assert!(
                !catalog_yaml(key, "services")
                    .expect("services catalog")
                    .contains("mailto:"),
                "{key:?} services contain an email draft link"
            );
        }
    }

    /// A brand's copy dials its own line. The firm's accessibility copy also
    /// accepts the office line published on the matching static page.
    #[test]
    fn every_tel_link_in_a_brands_copy_dials_a_published_number() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("locales/en");
        for key in BrandKey::ALL {
            let Ok(entries) = std::fs::read_dir(root.join(key.as_str())) else {
                continue;
            };
            let dial = webapp::components::site_footer::tel_href(
                key.resolve_branding(&views::brand::DEFAULT_BRANDING)
                    .firm_phone,
            );
            for path in entries.map(|entry| entry.expect("locale entry").path()) {
                let yaml = std::fs::read_to_string(&path).expect("locale file");
                for (at, _) in yaml.match_indices("tel:") {
                    let found: String = yaml[at..]
                        .chars()
                        .take_while(|c| *c == ':' || c.is_ascii_alphanumeric() || *c == '+')
                        .collect();
                    let published_accessibility_line = *key == BrandKey::GuiebShook
                        && path.file_name().is_some_and(|name| name == "home.yaml")
                        && include_str!("../../server/sites/guieb-shook/legal/accessibility.html")
                            .contains(&format!(r#"href="{found}""#));
                    let file = path.display();
                    assert!(
                        found == dial || published_accessibility_line,
                        "Unexpected phone link in {file}"
                    );
                }
            }
        }
    }

    /// The firm's own site markets to businesses alone, never individuals.
    ///
    /// Asserted on the rendered copy rather than the routing table, because a
    /// page can be unreachable while the words that sold it survive in the
    /// hero, the plan chooser, or a link.
    ///
    /// The audience check looks for "business", not "technology": the hero
    /// names the whole business-agreement catalog (employment, privacy,
    /// blockchain, tax, government contracts), of which the `services` list's
    /// opening `Technology transactions` is one part.
    #[test]
    fn the_home_page_no_longer_markets_to_individuals() {
        let content = home(&views::brand::DEFAULT_BRANDING);
        let mut text = vec![content.heading.clone(), content.lead.clone()];
        if let Some(service) = content.service.as_ref() {
            text.extend(service.body.iter().flatten().map(|run| run.text.clone()));
        }
        for practice in &content.practices {
            text.push(practice.heading.clone());
            text.push(practice.body.clone());
        }
        let text = text.join(" ");

        for gone in ["Personal plan", "Personal Plan", "your family", "/personal"] {
            assert!(
                !text.contains(gone),
                "{gone:?} still on the home page: {text}"
            );
        }
        assert!(
            text.to_lowercase().contains("business"),
            "and the audience is named: {text}"
        );
    }

    /// `/business` publishes its base package as a $50-a-day retainer.
    #[test]
    fn fractional_gc_publishes_its_fifty_dollar_day_rate() {
        let content = fractional_gc(&views::brand::DEFAULT_BRANDING);
        let offer = content.pricing.first().expect("the Business plan offer");
        assert_eq!(offer.price, "From $50");
        assert_eq!(offer.cadence.as_deref(), Some("/day"));
        for benefit in [
            "Contract-library access",
            "Name Guieb & Shook P.C. as your counsel",
            "$10,000 minimum retainer to start",
            "60 days before daily credits run out",
            "unchanged template for signature at $5",
            "Notations for prepared or revised documents start at $100",
            "One agreed scope and price for each Notation",
        ] {
            assert!(
                offer
                    .features
                    .iter()
                    .any(|feature| feature.contains(benefit)),
                "the Business plan names {benefit:?}: {:?}",
                offer.features
            );
        }
        assert!(
            offer.blurb.contains("From $50/day"),
            "the Business plan qualifies its daily starting price"
        );
        assert_eq!(
            offer.day_rate.as_ref().map(|badge| badge.amount),
            Some(50),
            "the Business plan renders the matching $50 bill mark"
        );
        assert!(
            offer
                .day_rate
                .as_ref()
                .is_some_and(|badge| badge.image_src.ends_with("fifty-dollar-bill.jpg")),
            "the Business plan uses the published $50 bill asset"
        );
    }

    #[test]
    fn litigation_starts_with_a_free_consultation_without_a_plan() {
        let content = litigation(&views::brand::DEFAULT_BRANDING);
        let text = content
            .body
            .iter()
            .flatten()
            .map(|run| run.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(content.cta_label, "Request a free consultation");
        assert!(content.lead.contains("free consultation"));
        assert!(text.contains("do not need a plan"));
        assert!(text.contains("what it costs before you decide"));
        assert!(!text.contains("Navigator"));
        // Scoped to company disputes, and saying so — without it the page
        // keeps drawing individual matters through a different door.
        for named in [
            "intellectual property",
            "employment",
            "investor",
            "We do not take personal injury",
        ] {
            assert!(text.contains(named), "disputes names {named:?}: {text}");
        }
        assert!(
            text.contains("We do not promise a result"),
            "no outcome promise: {text}"
        );
    }

    /// Every word one of these pages renders, flattened, so a claim placed in
    /// any field — a lead, a card body, a step, a chip — is visible to a
    /// guard here. Scoped to this test module rather than reused from
    /// `firm_copy::firm_copy_tests`, whose `band_text` guards Neon's public pages.
    fn dyd_page_text(content: &PageContent) -> String {
        fn paragraphs(body: &[Vec<Run>]) -> String {
            body.iter()
                .flat_map(|p| p.iter().map(|r| r.text.clone()))
                .collect::<Vec<_>>()
                .join(" ")
        }
        let bands = content
            .bands
            .iter()
            .map(|band| match band {
                Band::Statement {
                    heading,
                    lead,
                    body,
                } => {
                    format!("{heading} {lead} {}", paragraphs(body))
                }
                Band::Cards {
                    overline,
                    heading,
                    description,
                    items,
                    ..
                } => {
                    let cards = items
                        .iter()
                        .map(|c| {
                            format!("{} {} {}", c.title, c.chips.join(" "), paragraphs(&c.body))
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!(
                        "{overline} {heading} {} {cards}",
                        description.clone().unwrap_or_default()
                    )
                }
                Band::Steps {
                    overline,
                    heading,
                    description,
                    items,
                    tabs,
                    ..
                } => {
                    let steps = items
                        .iter()
                        .chain(tabs.iter().flat_map(|tab| tab.items.iter()))
                        .map(|s| format!("{} {}", s.title, paragraphs(&s.body)))
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!(
                        "{overline} {heading} {} {steps}",
                        description.clone().unwrap_or_default()
                    )
                }
                Band::Cta { heading, body, .. } => {
                    format!("{heading} {}", body.clone().unwrap_or_default())
                }
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "{} {} {} {bands}",
            content.tagline, content.hero_lead, content.meta_description
        )
    }

    #[test]
    fn vesta_home_resolves_all_six_photos_through_the_asset_origin() {
        let estate = home(&views::brand::VESTA_BRANDING)
            .estate
            .expect("estate offer");
        assert_eq!(estate.photos.len(), 6);
        for ([url, alt], (key, expected_alt)) in
            estate.photos.iter().zip(views::assets::VESTA_PHOTOS)
        {
            assert_eq!(url, &views::assets::asset_url(key));
            assert_eq!(alt, expected_alt);
        }
    }

    #[test]
    fn privacy_offer_has_only_monthly_and_prepaid_annual_prices() {
        let branding = &views::brand::DELETE_YOUR_DATA_BRANDING;
        let content = home(branding);
        let privacy = content.privacy.expect("privacy offer");
        assert_eq!(privacy.price, "$29/mo");
        assert_eq!(privacy.price_term, "");
        assert!(
            privacy.household_note.is_empty(),
            "no household surcharge is advertised: {}",
            privacy.household_note
        );
        assert!(privacy
            .benefits
            .iter()
            .any(|item| item[1].contains("Choose whether to opt in")));
        assert!(content.practices.is_empty());
        assert!(content.service.is_none());
        let text = serde_yaml::to_string(&privacy).expect("privacy copy serializes");
        assert!(
            !text.contains("$50"),
            "the retired annual price survives: {text}"
        );
        assert_eq!(privacy.annual_price, "$290/year");
        assert_eq!(privacy.annual_term, "");
        assert!(privacy.annual_household_note.contains("Prepay"));
        for retired in ["$30", "$300", "$20", "$200", "additional member"] {
            assert!(!text.contains(retired), "retired offer: {retired}");
        }
        assert!(privacy.offer_note.contains("non-legal service"));
        assert!(!text.contains("we guarantee"));
        assert!(home(&views::brand::DEFAULT_BRANDING).privacy.is_none());
        assert!(home(&views::brand::VESTA_BRANDING).privacy.is_none());
        let services = dyd_page_text(&legal_services(branding));
        assert!(services.contains("$29/mo") && services.contains("$290/year"));
        assert!(!services.contains("$50"));
    }

    #[test]
    fn privacy_prices_are_consistent_across_public_referrals_and_summaries() {
        for (name, text) in [
            (
                "privacy home",
                include_str!("../locales/en/delete-your-data/home.yaml"),
            ),
            (
                "privacy services",
                include_str!("../locales/en/delete-your-data/services.yaml"),
            ),
            (
                "gateway",
                include_str!("../locales/en/neon/gateway-delete-your-data.yaml"),
            ),
            (
                "mission",
                views::brand::DELETE_YOUR_DATA_BRANDING.mission_description,
            ),
            (
                "service",
                views::brand::DELETE_YOUR_DATA_BRANDING.service_description,
            ),
        ] {
            assert!(text.contains("$29") && text.contains("$290"), "{name}");
            assert!(
                text.contains("prepaid") || text.contains("Prepay"),
                "{name}"
            );
            for retired in ["$30", "$300", "$20", "$200", "additional member"] {
                assert!(!text.contains(retired), "{name}: retired offer {retired}");
            }
        }
    }

    /// The privacy home points a reader to the optional death check through
    /// Vesta Estate Planning's production home, the same way the Neon gateways
    /// resolve theirs.
    #[test]
    fn privacy_home_links_the_death_check_referral() {
        let branding = &views::brand::DELETE_YOUR_DATA_BRANDING;
        let privacy = home_for_host(branding).privacy.expect("privacy offer");
        let hrefs: Vec<&str> = privacy
            .sibling_practices
            .iter()
            .map(|referral| referral.href.as_str())
            .collect();
        assert_eq!(hrefs, ["https://www.vestaestateplanning.com"]);
        let death_check = &privacy.sibling_practices[0];
        assert_eq!(death_check.heading, "An optional death check.");
        assert!(death_check.body.contains("Vesta Estate Planning"));
        assert!(death_check.body.contains("triggers"));
        assert!(!death_check.body.contains("guarantee"));
        // The life-insurance note carries a linked source for each claim.
        assert!(death_check.note.contains("life insurer"));
        let citations: Vec<&str> = death_check
            .sources
            .iter()
            .map(|[citation, _]| citation.as_str())
            .collect();
        assert_eq!(
            citations,
            [
                "Nev. Rev. Stat. § 688A.140",
                "Nev. Rev. Stat. § 688D.090",
                "Patronis v. United Ins. Co. of Am., No. 1D18-2114 (Fla. 1st DCA June 3, 2020)",
            ]
        );
        assert!(
            death_check
                .sources
                .iter()
                .all(|[_, url]| url.starts_with("https://")),
            "every citation carries its link"
        );
    }

    /// An authored `path` is appended to the sibling brand's resolved home.
    /// Shipped catalogs omit it and land on the front door; the field exists
    /// so a card can name a page of that brand instead.
    #[test]
    fn a_sibling_practice_path_is_appended_to_the_resolved_home() {
        let copies = vec![views::locales::SiblingPracticeCopy {
            brand: "vesta".into(),
            path: "/free-legal-resources".into(),
            eyebrow: "eyebrow".into(),
            heading: "heading".into(),
            body: "body".into(),
            cta_label: "cta".into(),
            note: String::new(),
            sources: vec![],
        }];
        let cards = super::sibling_practices(copies);
        assert_eq!(cards.len(), 1);
        assert_eq!(
            cards[0].href,
            "https://www.vestaestateplanning.com/free-legal-resources"
        );
    }

    /// The home tells the consumer Navigator story: anyone can use it, then
    /// how to connect in chat.
    #[test]
    fn neon_home_presents_agentic_lawyering_for_everyone() {
        let content = neon_home(&views::brand::DEFAULT_BRANDING);
        assert_eq!(content.tagline, "Exacting Agentic Lawyering");
        assert_eq!(
            content.head_title,
            "Neon Law | Agentic Lawyering for Everyone"
        );
        assert_eq!(
            content.hero_cta.as_ref().expect("template door").href,
            "/notations"
        );
        let kinds: Vec<&str> = content
            .bands
            .iter()
            .map(|band| match band {
                Band::Cards { .. } => "cards",
                Band::Steps { .. } => "steps",
                Band::Downloads { .. } => "downloads",
                _ => panic!("the home publishes only cards, steps, and downloads"),
            })
            .collect();
        assert_eq!(kinds, ["cards", "steps", "downloads"]);
        assert_eq!(
            content.hero_lead,
            "Open-source agentic legal software used by lawyers and \
             pro se litigants to exercise legal rights."
        );
        let text = serde_yaml::to_string(&content).expect("home serializes");
        assert!(!text.contains("Represent yourself"));
        let Band::Cards {
            description, items, ..
        } = &content.bands[0]
        else {
            panic!("the home opens on its cards");
        };
        assert_eq!(items.len(), 3, "the home publishes three doors");
        assert_eq!(
            description.as_deref(),
            Some(concat!(
                "Navigator ships with an MCP to use in your LLM inferences, a CLI to run legal ",
                "software on your machine, an LSP to help you write efficient markdown Notation ",
                "templates, and a Web service to securely store your data and durably execute ",
                "your legal workflows."
            ))
        );
        assert!(text.contains("href: /lawyers"));
        assert!(!text.contains("href: /navigator"));
        for retired in [
            "Attorneys for the Ambitious",
            "$5,000",
            "$50",
            "Book Consultation",
        ] {
            assert!(!text.contains(retired), "the home still markets {retired}");
        }
        for retired in ["/nautilus", "Nautilus", "$29", "consultation", "Book"] {
            assert!(!text.contains(retired), "the home publishes {retired}");
        }
    }

    #[test]
    fn neon_lawyers_page_maps_the_connected_project() {
        let content = lawyers(&views::brand::DEFAULT_BRANDING);
        assert_eq!(content.tagline, "Connected Legal Agents");
        let kinds: Vec<&str> = content
            .bands
            .iter()
            .map(|band| match band {
                Band::ProjectNetwork { .. } => "project_network",
                Band::Video { .. } => "video",
                Band::Cta {
                    action, body_runs, ..
                } => {
                    assert!(action.is_none(), "the closing band keeps its inquiry form");
                    assert!(body_runs.iter().any(|run| {
                        run.text == "public repository"
                            && run.href.as_deref()
                                == Some("https://www.github.com/neon-law/navigator")
                    }));
                    "cta"
                }
                _ => panic!("the lawyers page publishes the connected Project"),
            })
            .collect();
        assert_eq!(kinds, ["project_network", "video", "cta"]);
        let text = serde_yaml::to_string(&content).expect("lawyers serializes");
        assert!(!text.contains("href: /navigator"));
        assert_ne!(content.tagline, "Exacting Agentic Lawyering");
    }

    /// Vesta sells one estate plan and one subscription. The Signals card says
    /// enrollment is closed and sends the reader to Vesta's contact page.
    #[test]
    fn vesta_sells_the_estate_plan_and_signals_only() {
        let bands = home(&views::brand::VESTA_BRANDING)
            .estate
            .expect("estate offer")
            .services;
        let priced: Vec<_> = bands
            .iter()
            .filter_map(|band| match band {
                RenderedBand::Steps { items, .. } => Some(items),
                _ => None,
            })
            .flatten()
            .map(|item| (item.id.as_deref(), item.price.as_deref()))
            .collect();
        assert_eq!(
            priced,
            [(Some("plan"), Some("$950")), (Some("signals"), Some("$50"))]
        );
        let text = serde_yaml::to_string(&bands).expect("bands serialize");
        assert!(text.contains("Enrollment is not open yet"), "{text}");
        assert!(!text.contains("www.signals.law"), "{text}");
    }

    #[test]
    fn neon_home_omits_the_outside_practice_directory() {
        let company = home(&views::brand::DEFAULT_BRANDING)
            .company
            .expect("Neon home has the company section");
        let text = serde_yaml::to_string(&company).expect("company copy serializes");
        assert!(!text.contains("For life outside the company."));
        assert!(
            !text.contains("Neon Law also helps you find the right Guieb & Shook P.C. practice")
        );
        for retired in [
            "/immigration",
            "/delete-your-data",
            "/estate-planning",
            "/divorce",
        ] {
            assert!(
                !text.contains(retired),
                "the company home catalog must not publish {retired}"
            );
        }
    }

    #[test]
    fn delete_your_data_gateway_resolves_the_cta_from_the_registry() {
        let production = delete_your_data_gateway(&views::brand::DEFAULT_BRANDING);
        assert_eq!(
            production
                .hero_cta
                .as_ref()
                .expect("gateway carries a hero CTA")
                .href,
            "https://www.deleteyourdata.com"
        );
    }

    /// The gateway wears the practice skin, names the destination, and never
    /// claims every trace of a reader's personal information can be removed
    /// — the one overclaim ENG-898 specifically forbids.
    #[test]
    fn delete_your_data_gateway_never_claims_complete_removal() {
        let content = delete_your_data_gateway(&views::brand::DEFAULT_BRANDING);
        assert!(matches!(
            content.skin,
            webapp::marketing_page::PageSkin::Practice
        ));
        assert_eq!(
            content.hero_cta.as_ref().expect("hero CTA").label,
            "Visit DeleteYourData.com"
        );
        let text = format!("{} {}", content.hero_lead, content.title).to_lowercase();
        assert!(text.contains("deleteyourdata.com"), "{text}");
        for overclaim in [
            "remove all your",
            "erase everything",
            "every trace of your personal information can be erased",
            "guarantee",
        ] {
            assert!(!text.contains(overclaim), "overclaims removal: {text}");
        }
        assert!(
            text.contains("does not promise") || text.contains("cannot promise"),
            "and says so plainly: {text}"
        );
    }

    /// The `/estate-planning` gateway's CTA resolves from the registry, names
    /// Vesta Estate Planning, names the living trust plan, and never promises a tax or creditor outcome.
    #[test]
    fn estate_planning_gateway_names_vesta_and_promises_no_outcome() {
        let production = estate_planning_gateway(&views::brand::DEFAULT_BRANDING);
        assert_eq!(
            production
                .hero_cta
                .as_ref()
                .expect("gateway carries a hero CTA")
                .href,
            "https://www.vestaestateplanning.com"
        );

        let content = estate_planning_gateway(&views::brand::DEFAULT_BRANDING);
        assert!(matches!(
            content.skin,
            webapp::marketing_page::PageSkin::Practice
        ));
        assert_eq!(
            content.hero_cta.as_ref().expect("hero CTA").label,
            "Visit Vesta Estate Planning"
        );
        let text = content.hero_lead.to_lowercase();
        assert!(text.contains("vesta estate planning"), "{text}");
        assert!(text.contains("living trust"), "{text}");
        assert!(text.contains("across the country"), "{text}");
        assert!(text.contains("applicable law permit"), "{text}");
        for promise in ["tax result", "avoid probate", "asset protection is"] {
            assert!(
                !text.contains(promise),
                "estate gateway promises {promise:?}"
            );
        }
        assert!(
            text.contains("no trust guarantees a particular tax or creditor result"),
            "and says so plainly: {text}"
        );
    }

    /// The `/divorce` gateway's CTA resolves from the registry, names Daybridge
    /// Divorce, and avoids advertised prices or outcome promises.
    #[test]
    fn divorce_gateway_names_the_practice_and_promises_no_outcome() {
        let production = divorce_gateway(&views::brand::DEFAULT_BRANDING);
        assert_eq!(
            production
                .hero_cta
                .as_ref()
                .expect("gateway carries a hero CTA")
                .href,
            "https://www.daybridgedivorce.com"
        );

        let content = divorce_gateway(&views::brand::DEFAULT_BRANDING);
        assert!(matches!(
            content.skin,
            webapp::marketing_page::PageSkin::Practice
        ));
        assert_eq!(
            content.hero_cta.as_ref().expect("hero CTA").label,
            "Visit Daybridge Divorce"
        );
        let text = content.hero_lead.to_lowercase();
        assert!(text.contains("daybridge divorce"), "{text}");
        assert!(!text.contains('$'), "{text}");
        assert!(!text.contains("we guarantee"), "{text}");
        assert!(
            text.contains("no result or timeline is promised"),
            "and says so plainly: {text}"
        );
    }

    // --- ENG-744…749: the practice brands, and the lines that bind them ---

    /// Every word a practice brand publishes, home and services together, so
    /// a constraint is checked against the whole site rather than one page.
    fn brand_text(key: views::brand::BrandKey) -> String {
        let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
        let home = home(branding);
        let mut text = vec![
            home.head_title.clone(),
            home.meta_description.clone(),
            home.heading.clone(),
            home.lead.clone(),
        ];
        if let Some(service) = home.service.as_ref() {
            text.extend(service.body.iter().flatten().map(|run| run.text.clone()));
        }
        if let Some(estate) = home.estate.as_ref() {
            text.push(serde_yaml::to_string(estate).expect("estate copy serializes"));
        }
        for practice in &home.practices {
            text.push(practice.heading.clone());
            text.push(practice.body.clone());
        }
        text.push(dyd_page_text(&legal_services(branding)));
        if key == BrandKey::Abhaya {
            for (_, stem) in views::brand::ABHAYA_PETITION_PAGES {
                text.push(dyd_page_text(&super::petition(branding, stem)));
            }
        }
        text.push(branding.mission_description.to_string());
        text.push(branding.service_description.to_string());
        text.join(" ")
    }

    const PRACTICE_BRANDS: &[views::brand::BrandKey] = &[
        views::brand::BrandKey::Vesta,
        views::brand::BrandKey::Abhaya,
    ];

    /// Every practice brand loads every catalog it declares. A missing file
    /// is a test failure here rather than a panic on a visitor's first
    /// request.
    #[test]
    fn every_practice_brand_publishes_the_pages_it_declares() {
        for key in PRACTICE_BRANDS {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            for stem in key.catalog_pages() {
                let yaml = catalog_yaml(*key, stem).expect("declared catalog exists");
                views::locales::parse_locale_file(stem, yaml).expect("typed catalog");
            }
            let key_name = key.as_str();
            assert!(
                !home(branding).heading.is_empty(),
                "{key_name} home renders",
            );
            let key_name = key.as_str();
            assert!(
                !dyd_page_text(&legal_services(branding)).is_empty(),
                "{key_name} services renders",
            );
        }
    }

    /// No brand promises a result, anywhere. Attorney advertising rules make
    /// this the one claim none of these sites may make, whatever the
    /// practice area. Preserve an explicit denial that a result is guaranteed
    /// without treating that disclaimer as an affirmative promise.
    #[test]
    fn no_practice_brand_promises_an_outcome() {
        for key in PRACTICE_BRANDS {
            let text = brand_text(*key)
                .to_lowercase()
                .replace("does not guarantee that", "");
            for promise in [
                "we guarantee",
                "guaranteed result",
                "we will win",
                "you will win",
                "we always win",
                "guarantee that",
            ] {
                let key_name = key.as_str();
                assert!(
                    !text.contains(promise),
                    "{key_name} promises an outcome: {promise:?}",
                );
            }
        }
    }

    /// Abhaya may never imply it can secure or speed a USCIS decision.
    #[test]
    fn abhaya_never_implies_it_controls_uscis() {
        let text = brand_text(views::brand::BrandKey::Abhaya).to_lowercase();
        for claim in [
            "we can get you a visa",
            "guaranteed approval",
            "fast-track",
            "expedite your case",
            "we can speed",
            "approval is certain",
        ] {
            assert!(!text.contains(claim), "Abhaya implies {claim:?}");
        }
        assert!(
            text.contains("cannot promise"),
            "and says so plainly: {text}"
        );
    }

    /// Every public brand says whose practice it is. That disclosure is what
    /// keeps a trade name from being misleading, so it is derived from the
    /// brand rather than listed.
    #[test]
    fn every_public_brand_names_the_firm_behind_it() {
        for key in views::brand::BrandKey::ALL {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            let firm = "Guieb & Shook P.C.";
            let key_name = key.as_str();
            assert_eq!(
                branding.firm.legal_entity, firm,
                "{key_name} names the firm",
            );
            let key_name = key.as_str();
            assert_ne!(
                branding.firm.site_name, branding.firm.legal_entity,
                "{key_name} publishes a public brand name distinct from its legal entity",
            );
        }
    }

    /// Nothing in this family loads a third-party font or analytics host.
    #[test]
    fn no_practice_brand_copy_references_a_third_party_host() {
        for key in PRACTICE_BRANDS {
            let text = brand_text(*key).to_lowercase();
            for host in [
                "fonts.googleapis.com",
                "fonts.gstatic.com",
                "google-analytics",
                "googletagmanager",
                "facebook.net",
            ] {
                assert!(!text.contains(host), "{} references {host}", key.as_str());
            }
        }
    }

    /// A provenance section keeps each mark, the ledger, and the note runs.
    #[test]
    fn provenance_section_keeps_every_mark_and_the_note() {
        use views::locales::{
            CopyRun, ProvenanceLedgerRowCopy, ProvenanceMark, ProvenancePillarCopy,
            ProvenanceSectionCopy, ProvenanceStepCopy,
        };
        use webapp::home::ProvenanceMark as RenderedMark;

        let section = provenance_to_home(ProvenanceSectionCopy {
            overline: "Record".into(),
            heading: "How a request moves".into(),
            heading_accent: "in order".into(),
            lead: "Each step is kept.".into(),
            steps: vec![
                ProvenanceStepCopy {
                    mark: ProvenanceMark::Request,
                    label: "Ask".into(),
                    detail: "The request arrives.".into(),
                },
                ProvenanceStepCopy {
                    mark: ProvenanceMark::Attorney,
                    label: "Review".into(),
                    detail: "A lawyer reads it.".into(),
                },
                ProvenanceStepCopy {
                    mark: ProvenanceMark::Chain,
                    label: "File".into(),
                    detail: "The record stays.".into(),
                },
            ],
            ledger_heading: "Ledger".into(),
            ledger_caption: "What followed.".into(),
            ledger: vec![ProvenanceLedgerRowCopy {
                label: "Intake".into(),
                status: "Kept".into(),
            }],
            pillars: vec![ProvenancePillarCopy {
                heading: "Privacy".into(),
                body: "The file stays with the firm.".into(),
            }],
            notes: vec![vec![CopyRun {
                text: "A lawyer reviews the record.".into(),
                ..CopyRun::default()
            }]],
        });
        assert_eq!(
            section
                .steps
                .iter()
                .map(|step| step.mark)
                .collect::<Vec<_>>(),
            vec![
                RenderedMark::Request,
                RenderedMark::Attorney,
                RenderedMark::Chain
            ]
        );
        assert_eq!(section.ledger[0].status, "Kept");
        assert_eq!(section.pillars[0].heading, "Privacy");
        assert_eq!(section.notes[0][0].text, "A lawyer reviews the record.");

        let testimonials = BandCopy::Testimonials {
            anchor: "reviews".into(),
            overline: "Clients".into(),
            heading: "What they said".into(),
            description: Some("Published reviews.".into()),
            items: vec![views::locales::TestimonialEntryCopy {
                author: "A. Client".into(),
                when: "2026".into(),
                body: "The firm wrote back.".into(),
            }],
        };
        let Band::Testimonials { items, .. } = band(testimonials, None) else {
            panic!("testimonials band");
        };
        assert_eq!(items[0].author, "A. Client");
        assert_eq!(items[0].body, "The firm wrote back.");
    }

    /// The through-stack gate for the new copy fields: Daybridge's real
    /// `services.yaml` parses, and its `on_ramp` block and per-stage
    /// `details` reach the rendered `Band` — the fields `serde` would
    /// otherwise drop silently (no `deny_unknown_fields` on the copy types).
    #[test]
    fn daybridge_onramp_and_details_flow_through_the_whole_stack() {
        let branding = &views::brand::DAYBRIDGE_BRANDING;
        let _yaml = catalog_yaml(branding.brand_key, "services")
            .expect("invariant: daybridge publishes services");
        let content = legal_services(branding);
        let Some(RenderedBand::Steps { on_ramp, items, .. }) = content
            .bands
            .into_iter()
            .find(|band| matches!(band, RenderedBand::Steps { .. }))
        else {
            panic!("daybridge services carries a steps band");
        };
        let on_ramp = on_ramp.expect("invariant: daybridge authors an on_ramp");
        assert_eq!(
            on_ramp.title,
            "The best case is the one that never gets filed."
        );
        assert_eq!(on_ramp.entries.len(), 3);
        assert!(on_ramp.safety.contains("may not be safe"));
        assert_eq!(
            items.iter().filter(|step| !step.details.is_empty()).count(),
            9
        );
        assert!(
            items
                .iter()
                .flat_map(|step| &step.details)
                .all(|line| line.len() < 80),
            "details are authored short lines, pre-wrapped for the SVG"
        );
        assert!(items
            .iter()
            .find(|step| step.id.as_deref() == Some("uncontested"))
            .expect("Daybridge publishes an uncontested path")
            .details
            .iter()
            .any(|line| line.contains("New York, we represent one spouse")));
    }

    #[test]
    fn vesta_fee_schedule_has_no_daybridge_onramp() {
        fn render_services(branding: &'static views::brand::Branding) -> String {
            let content = legal_services(branding);
            let mut dom = dioxus::prelude::VirtualDom::new_with_props(
                webapp::marketing_page::MarketingPage,
                webapp::marketing_page::MarketingPageProps {
                    chrome: webapp::public_chrome::PublicChrome {
                        brand_name: branding.firm.site_name.to_string(),
                        ..webapp::public_chrome::PublicChrome::default()
                    },
                    content,
                    lead_capture: webapp::lead_capture::LeadCaptureContext::default(),
                    query: String::new(),
                    path: String::new(),
                    hero_phone: String::new(),
                },
            );
            dom.rebuild_in_place();
            dioxus_ssr::render(&dom)
        }
        let vesta = render_services(&views::brand::VESTA_BRANDING);
        assert!(
            !vesta.contains("fm-onramp"),
            "vesta renders no on-ramp markup"
        );
    }

    /// The world, team, free-resources, probate, and testimonial pages each read the mounted brand's own copy, and
    /// a brand that does not ship a page gets none.
    #[test]
    fn brand_pages_read_the_mounted_brands_copy() {
        for &key in BrandKey::ALL {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            let site = branding.firm.site_name;
            let world = world(branding);
            assert_eq!(world.head_title, format!("{site} | World"));
            assert!(!world.intro.is_empty() && !world.intro.contains("{site_name}"));
            assert!(!world.country_names.is_empty());
            assert_eq!(
                free_resources(branding).is_some(),
                key.catalog_pages().contains(&"free-resources"),
                "{key:?}"
            );
            assert_eq!(
                daybridge_testimonial_invitation(branding).is_some(),
                key == BrandKey::Daybridge,
                "{key:?}"
            );
            let team = team(branding);
            assert!(!team.head_title.contains("{site_name}"), "{key:?}");
        }
        let vesta = &views::brand::VESTA_BRANDING;
        let resources = free_resources(vesta).expect("Vesta publishes free resources");
        assert!(!resources.free_statement.is_empty());
        let probate = probate(vesta);
        assert!(!probate.bands.is_empty());
    }

    /// A page's YAML can carry a photo strip and a figures band; each reaches the rendered page with its copy.
    #[test]
    fn photo_and_stats_bands_render_from_yaml() {
        let yaml = "head_title: \"{site_name} | Example\"\nmeta_description: Search line.\ntitle: Example\n\
                    bands:\n  - kind: photos\n    items:\n      - asset_key: img/example.jpg\n        alt: An example office\n\
                    \x20 - kind: stats\n    anchor: figures\n    overline: Results\n    heading: By the numbers\n\
                    \x20   items:\n      - value: 7 weeks\n        label: Typical timeline\n        note: for many matters\n";
        let page = marketing_page(
            load(yaml, &views::brand::DEFAULT_BRANDING),
            None,
            &views::brand::DEFAULT_BRANDING,
        );
        let [RenderedBand::Photos(photos), RenderedBand::Stats {
            anchor,
            heading,
            items,
            ..
        }] = page.bands.as_slice()
        else {
            panic!("a photo strip then a figures band");
        };
        assert_eq!(photos[0].alt, "An example office");
        let src = &photos[0].src;
        assert!(src.ends_with("img/example.jpg"), "{src}");
        assert_eq!(
            (anchor.as_str(), heading.as_str()),
            ("figures", "By the numbers")
        );
        assert_eq!(items[0].value, "7 weeks");
        assert_eq!(items[0].note, "for many matters");
    }

    #[test]
    fn a_packaged_service_carries_its_members_and_plan_price() {
        let neon = catalog_yaml(
            BrandKey::Neon,
            views::locales::services::SERVICES_CATALOG_STEM,
        )
        .expect("Neon ships a services catalog");
        assert!(views::locales::services::ServicesCatalog::parse(neon).is_ok());
        let catalog = views::locales::services::ServicesCatalog::parse(
            "catalog_version: 2
flat_fee: $50
categories:
  - value: company
    label: Start a business
  - value: estate
    label: Wills and family plans
services:
  - id: llc-file
    item: '1101'
    name: Start a company
    blurb: We set up your company.
    category: company
    flat_fee: form
    period: per form
    includes:
      - Prepare the papers
    package:
      of:
        - will
      extras:
        - name: An owners agreement
          amount: $50
    plan_price:
      amount: $25
      plan: Business plan
  - id: will
    item: '1202'
    name: A will
    blurb: A simple will.
    category: estate
    amount: $350
    period: per will
    includes:
      - One will
",
        )
        .expect("the synthetic catalog parses");
        let packaged = service(&catalog, catalog.get("llc-file").unwrap());
        assert_eq!(
            packaged.package.map(|quote| quote.members),
            Some(vec![
                "A will".to_string(),
                "An owners agreement".to_string()
            ])
        );
        let price = packaged.plan_price.expect("a plan price");
        assert_eq!(
            (price.amount.as_str(), price.plan.as_str()),
            ("$25", "Business plan")
        );
        assert_eq!(packaged.fee.as_deref(), Some("$50"));
        let will = service(&catalog, catalog.get("will").unwrap());
        assert!(will.package.is_none() && will.plan_price.is_none());
        assert!(will.audience.contains("family"));
    }

    #[test]
    fn a_card_naming_a_brand_wears_that_brands_mark() {
        let logo = |yaml: &str| super::card(serde_yaml::from_str(yaml).unwrap()).logo_href;
        let key = views::brand::BrandKey::Vesta;
        let named = logo(&format!(
            "title: Sample\nbody: []\nbrand: {}\n",
            key.as_str()
        ));
        let mark = key
            .resolve_branding(&views::brand::DEFAULT_BRANDING)
            .firm
            .logo_href;
        assert_eq!(named.as_deref(), Some(mark));
        assert_eq!(logo("title: Sample\nbody: []\n"), None);
    }
}
