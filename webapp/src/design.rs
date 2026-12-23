//! `/design` — the firm's living design system, rendered through Dioxus.
//!
//! The gallery renders the **Dioxus Components** this crate owns
//! (`crate::components`), styled by the Dioxus Components theme
//! (`server/public/css/theme.css`), so a contributor sees the real components
//! the pages use. Every block below is the production component, so the gallery
//! can never drift from what ships.
//!
//! Three contracts the theme inherits are visible here, and two of them are
//! enforced mechanically by the tests in [`crate::components`]:
//!
//! 1. **The leaf rule.** A themed component imports no application module — no
//!    router, no session, no `AppState`, no data access. It takes data and
//!    callbacks as props. `components_import_no_app_crate` walks the component
//!    sources and fails the build on a forbidden import.
//! 2. **Injected links.** A navigable component takes an `href` and renders a
//!    plain `<a>`. Nothing imports a router, so a themed component stays usable
//!    on an SSR-only page that ships no hydration bundle; a client that wants
//!    client-side navigation wraps the anchor at the call site.
//! 3. **Brand tokens.** Components emit semantic class names and every colour
//!    resolves through a `--nav-*` custom property, so every brand shares one
//!    surface. The palette section below draws each swatch from its token
//!    rather than a literal hex, and `components_declare_no_literal_colors`
//!    fails the build on a raw colour value in a component or in this gallery.
//!
//! The theme stylesheet is loaded through [`document::Stylesheet`] so it hoists
//! into the page head.

use dioxus::prelude::*;

use crate::marketing_page::{Band, Bands, Run, Step};
use serde::{Deserialize, Serialize};

use crate::charts::{BarChart, DeltaTone, DonutChart, LineChart, Series, SeriesPoint, StatCard};
use crate::components::aster::{AsterArtwork, AsterPose};
use crate::components::{
    wire_runs, Accordion, ActionItem, ActionList, AppLogo, AppNavbar, AppProfileMenu, Avatar,
    BackBreadcrumb, Badge, BadgeTone, Callout, CalloutTone, Card, CatalogHero, Choice, ChoiceGroup,
    ChoiceGroupOption, CitationHighlight, CitationRect, CiteCheckCitation, CiteCheckPane,
    CiteCheckSide, CiteCheckStatus, CiteCheckView, CodeBlock, Column, ConfirmDelete, CopyRun,
    DataTable, Empty, ExternalLink, FactCard, FactGrid, Feed, FeedAccent, FeedPost, FeedSource,
    Field, FooterAttorney, FooterBarLicense, FooterMembership, FooterNavLink, FooterOffice,
    FooterSocialLink, FormCard, GitHubStars, Hero, HeroAlign, HeroLevel, Honeypot, Icon, IconName,
    LawyerPortalBreadcrumb, LegalBlueprintDisclaimer, LocalTime, NavigatorDestination,
    NavigatorFooter, NavigatorFooterLink, NavigatorNavbar, NavigatorShell, NotationDocument,
    NotationDocumentData, OpenTermLink, Pagination, PaidInto, PaidIntoChip, PaidIntoPath, Panel,
    PeopleListInputs, PersonChoice, PersonPicker, PricingCard, PricingSection, Progress,
    PublicShell, QuestionStage, RowActions, RunParagraph, SampleMattersBanner, SealRole,
    SealSigner, SealState, Separator, SeparatorOrientation, SignatureSeal, SignatureSealData,
    SiteFooterLegal, SiteHeader, SiteNavLink, SocialMeta, SortState, Stage, StageWidth,
    StarRepoButton, StatEntry, StatGrid, StatusCell, StatusStrip, StepMeta, Stepper, StepperPanel,
    Tab, Tabs, TestimonialCard, TestimonialCards, TestimonialSection, Toast, ToastTone,
    ToggleGroup, ToggleOption, THEME_STYLESHEET_HREF,
};
// The vendor marks come from their own module rather than the theme root: they
// are the one component whose colours are a third party's rather than the
// deployment's, so they are kept visibly apart from the themed set.
use crate::components::resource_mark::{
    GitRepositoryGlyph, ResourceMark, ResourceMarkGlyph, WebGraphGlyph,
};
use crate::public_chrome::PublicChrome;

/// The demo table's advertised sort keys — the JSON:API contract's allow-list.
/// The `/design` route pre-handler (`portal::dioxus_app::design_router`) `400`s a
/// `?sort=` naming anything else, and this module keeps the same list so the
/// gallery and the guard never disagree.
pub const DEMO_SORT_KEYS: &[&str] = &["name", "role"];

/// One row of the `/design` demo table. Firm-authored council personas — a
/// synthetic fixture, never client data.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct DemoRow {
    pub name: String,
    pub role: String,
}

/// The demo table's URL contract: JSON:API `?sort=` plus `page[offset]`.
#[derive(Deserialize, Default)]
pub struct DemoQuery {
    #[serde(default)]
    pub sort: Option<String>,
    /// Rows to skip. Parsed leniently: a non-numeric `page[offset]` degrades to
    /// `None` (offset 0) instead of failing the whole query extraction and
    /// blanking the table.
    #[serde(
        default,
        rename = "page[offset]",
        deserialize_with = "crate::components::pagination::deserialize_lenient_u64"
    )]
    pub offset: Option<u64>,
    /// A non-authoritative name/email filter for the person-picker example.
    #[serde(default)]
    pub design_person_id_search: Option<String>,
    /// 1-indexed current step of the focus-set stepper specimen. Same lenient
    /// parsing as `page`: a missing or non-numeric value degrades to step 1
    /// rather than failing the whole query extraction.
    #[serde(default, deserialize_with = "deserialize_lenient_page")]
    pub step: Option<u32>,
}

/// Deserialize `?step=` leniently: a missing, blank, or non-numeric value
/// yields `None` (step 1) rather than failing the `Query` extraction.
fn deserialize_lenient_page<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    Ok(parse_page(raw.as_deref()))
}

/// Parse a raw positive integer, or `None` when it is absent, blank, or not one.
fn parse_page(raw: Option<&str>) -> Option<u32> {
    raw.and_then(|value| value.trim().parse::<u32>().ok())
}

/// The rendered demo-table view: the current page's rows, the active sort (so
/// the header anchors can build the toggle links), and the paging position.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct DemoView {
    pub rows: Vec<DemoRow>,
    pub sort: String,
    pub page: u32,
    pub total_pages: u32,
}

/// The synthetic dataset — firm-authored council personas (name, role). Small
/// enough to page in fours so the pagination control has something to do.
#[cfg(feature = "server")]
const DEMO_PERSONAS: &[(&str, &str)] = &[
    ("Aquarius", "Platform engineer"),
    ("Aries", "Incident commander"),
    ("Cancer", "New hire"),
    ("Capricorn", "Graybeard"),
    ("Libra", "Prospective client"),
    ("Sagittarius", "Product manager"),
    ("Scorpio", "Security engineer"),
    ("Virgo", "Engineering manager"),
];

/// Rows per page on the demo table.
#[cfg(feature = "server")]
const DEMO_PAGE_SIZE: usize = 4;

/// Load the demo table for the current request: read `?sort=` / `page[offset]`,
/// sort the synthetic rows, and return the requested page. The body runs on the
/// server (the `#[server]` macro stubs it for the wasm client); `?sort=` has
/// already been validated to the advertised keys by the route pre-handler, so
/// an unknown key never reaches here.
#[server]
pub async fn load_demo_table() -> Result<DemoView, ServerFnError> {
    let axum::extract::Query(query) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<DemoQuery>, _>()
            .await?;
    let sort = query.sort.unwrap_or_default();

    let mut rows: Vec<DemoRow> = DEMO_PERSONAS
        .iter()
        .map(|(name, role)| DemoRow {
            name: (*name).to_string(),
            role: (*role).to_string(),
        })
        .collect();

    // Sort by every advertised `?sort=` field in order, so a later field is the
    // tiebreaker for the earlier ones — the JSON:API multi-field contract this
    // reference implements. Unknown keys never reach here (the pre-handler
    // `400`s them) and contribute no ordering.
    sort_demo_rows(&mut rows, &sort);

    let total_rows = u64::try_from(rows.len()).unwrap_or(0);
    let page_size = u64::try_from(DEMO_PAGE_SIZE).unwrap_or(1);
    let (offset, page, total_pages) =
        crate::components::pagination::position(query.offset.unwrap_or(0), page_size, total_rows);
    let start = usize::try_from(offset).unwrap_or(0);
    let page = u32::try_from(page).unwrap_or(u32::MAX);
    let total_pages = u32::try_from(total_pages).unwrap_or(u32::MAX);
    let rows = rows.into_iter().skip(start).take(DEMO_PAGE_SIZE).collect();

    Ok(DemoView {
        rows,
        sort,
        page,
        total_pages,
    })
}

/// Read the person-picker's non-authoritative query filter from `/design`.
#[server]
pub async fn load_demo_person_search() -> Result<Option<String>, ServerFnError> {
    let axum::extract::Query(query) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<DemoQuery>, _>()
            .await?;
    Ok(query.design_person_id_search)
}

/// Sort `rows` in place by a JSON:API `?sort=` value, applying each advertised
/// field in order (a later field is the tiebreaker for the earlier ones). An
/// empty spec leaves the source order; an unadvertised key (impossible past the
/// route guard) contributes no ordering. Server-only — the sole caller is the
/// server function.
#[cfg(feature = "server")]
fn sort_demo_rows(rows: &mut [DemoRow], sort: &str) {
    let fields: Vec<(&str, bool)> = sort
        .split(',')
        .map(str::trim)
        .filter_map(|segment| match segment.strip_prefix('-') {
            Some(key) if !key.is_empty() => Some((key, true)),
            None if !segment.is_empty() => Some((segment, false)),
            // A lone `-` (empty key) or an empty segment contributes no field.
            _ => None,
        })
        .collect();

    rows.sort_by(|a, b| {
        for (key, descending) in &fields {
            let ordering = match *key {
                "name" => a.name.cmp(&b.name),
                "role" => a.role.cmp(&b.role),
                _ => std::cmp::Ordering::Equal,
            };
            let ordering = if *descending {
                ordering.reverse()
            } else {
                ordering
            };
            if ordering != std::cmp::Ordering::Equal {
                return ordering;
            }
        }
        std::cmp::Ordering::Equal
    });
}

/// The focus-set stepper specimen's steps, in order.
const FOCUS_SET_STEPS: &[(&str, &str)] = &[
    ("practice-area", "Practice area"),
    ("about-you", "About you"),
    ("review", "Review"),
];

/// Where each step in the focus-set specimen revisits: 1-indexed.
/// [`Stepper::step_hrefs`] only ever follows this for an already
/// completed step, so it is safe to hand it one for every step rather than
/// only the earlier ones.
fn focus_set_step_hrefs() -> Vec<Option<String>> {
    (1..=FOCUS_SET_STEPS.len())
        .map(|step| Some(format!("/design?step={step}#focus-set")))
        .collect()
}

/// Read `?step=` for the focus-set specimen and clamp it into range — a
/// missing, blank, or out-of-range value lands on step 1 rather than failing
/// the extraction or panicking on an out-of-bounds index.
#[server]
pub async fn load_focus_set_step() -> Result<u32, ServerFnError> {
    let axum::extract::Query(query) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<DemoQuery>, _>()
            .await?;
    let last = u32::try_from(FOCUS_SET_STEPS.len()).unwrap_or(1);
    Ok(query.step.unwrap_or(1).clamp(1, last))
}

/// One grounded code sample on the gallery, copied verbatim from a real
/// component source. `code` is an exact substring of the crate-relative
/// `source` file; the `snippets_are_exact_copies_of_cited_sources` test reads
/// each `source` and fails the build if a snippet drifts.
struct CodeSnippet {
    /// Crate-relative path (under `webapp/`) to the file this is copied from.
    source: &'static str,
    /// What the snippet demonstrates.
    caption: &'static str,
    /// The code, verbatim from `source`.
    code: &'static str,
}

/// The gallery's grounded snippets — real component source a contributor can
/// copy, each guarded by the drift test below.
const SNIPPETS: &[CodeSnippet] = &[
    CodeSnippet {
        source: "src/components/card.rs",
        caption: "The Card component",
        code: "#[component]
pub fn Card(
    children: Element,",
    },
    CodeSnippet {
        source: "src/components/icon.rs",
        caption: "The inline-SVG Icon component",
        code: "#[component]
pub fn Icon(name: IconName, #[props(default)] label: Option<String>) -> Element {",
    },
    CodeSnippet {
        source: "src/components/links.rs",
        caption: "The injected-link contract — an href prop, a plain anchor",
        code: "#[component]
pub fn ExternalLink(
    href: String,",
    },
];

/// The demo data table. Server-side rendered from `?sort=` / `page[offset]` via
/// [`use_server_future`], so the sorted, paged rows are in the pre-hydration
/// HTML and the header + pagination anchors work without JS. This is the
/// reference every list page copies.
#[component]
fn DemoTableSection() -> Element {
    let resource = use_server_future(load_demo_table)?;

    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => return rsx! { p { "Failed to load the demo table." } },
        None => return rsx! { p { "Loading…" } },
    };

    let sort = SortState::parse(Some(&view.sort));
    let columns = vec![
        Column::sortable("name", "Name"),
        Column::sortable("role", "Role"),
    ];
    // Paging preserves the active sort; a sort click resets to page 1 (so it is
    // deliberately not carried onto the header links).
    let page_query = if view.sort.is_empty() {
        Vec::new()
    } else {
        vec![("sort".to_string(), view.sort.clone())]
    };

    rsx! {
        DataTable {
            columns,
            sort,
            base_path: "/design".to_string(),
            for row in view.rows.iter() {
                tr { key: "{row.name}",
                    td { "{row.name}" }
                    td { "{row.role}" }
                }
            }
        }
        Pagination {
            current: view.page,
            total: view.total_pages,
            page_size: 4,
            base_path: "/design".to_string(),
            extra_query: page_query,
        }
    }
}

/// The dashboard showcase's period chips — which bucket size the line chart
/// draws. A client-side signal holds the choice, so a click swaps the buckets
/// with no round trip; the server render and the pre-hydration HTML carry
/// [`DashboardPeriod::Month`], the SSR-safe default, so the composition is
/// complete before any JavaScript runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DashboardPeriod {
    /// The trailing 14 days.
    Day,
    /// The trailing 12 months.
    #[default]
    Month,
}

impl DashboardPeriod {
    /// The chip's label.
    fn label(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Month => "Month",
        }
    }

    /// The fixture rows behind the chip's period: `(bucket, signed
    /// retainers, open matters)`.
    fn intake_rows(self) -> &'static [(&'static str, f64, f64)] {
        match self {
            Self::Day => DAILY_INTAKE,
            Self::Month => MONTHLY_INTAKE,
        }
    }
}

/// Synthetic daily intake — the trailing 14 days, firm-authored, never client
/// data. Every stat, chart, and table row on the showcase reads one of these
/// fixtures, so the composition's numbers agree with each other.
const DAILY_INTAKE: &[(&str, f64, f64)] = &[
    ("2026-10-17", 2.0, 8.0),
    ("2026-10-18", 1.0, 9.0),
    ("2026-10-19", 3.0, 7.0),
    ("2026-10-20", 1.0, 8.0),
    ("2026-10-21", 0.0, 8.0),
    ("2026-10-22", 2.0, 9.0),
    ("2026-10-23", 4.0, 11.0),
    ("2026-10-24", 2.0, 12.0),
    ("2026-10-25", 1.0, 10.0),
    ("2026-10-26", 3.0, 12.0),
    ("2026-10-27", 2.0, 14.0),
    ("2026-10-28", 1.0, 13.0),
    ("2026-10-29", 5.0, 16.0),
    ("2026-10-30", 3.0, 15.0),
];

/// Synthetic monthly intake — the trailing 12 months, ending with the current
/// month so the month view and the day view agree at their shared edge.
const MONTHLY_INTAKE: &[(&str, f64, f64)] = &[
    ("2025-11", 14.0, 22.0),
    ("2025-12", 11.0, 19.0),
    ("2026-01", 17.0, 25.0),
    ("2026-02", 15.0, 24.0),
    ("2026-03", 21.0, 29.0),
    ("2026-04", 19.0, 27.0),
    ("2026-05", 24.0, 31.0),
    ("2026-06", 22.0, 30.0),
    ("2026-07", 26.0, 34.0),
    ("2026-08", 25.0, 33.0),
    ("2026-09", 29.0, 37.0),
    ("2026-10", 31.0, 36.0),
];

/// Build the line chart's two series from a fixture: retainers on the front
/// of the ramp, open matters on the second tone.
fn intake_series(rows: &[(&str, f64, f64)]) -> Vec<Series> {
    vec![
        Series::new(
            "Signed retainers",
            0,
            rows.iter()
                .map(|(label, retainers, _)| SeriesPoint::new(*label, *retainers))
                .collect(),
        ),
        Series::new(
            "Open matters",
            1,
            rows.iter()
                .map(|(label, _, matters)| SeriesPoint::new(*label, *matters))
                .collect(),
        ),
    ]
}

/// Open matters by practice area — the donut's slices and, verbatim, the
/// rows beneath in the `DataTable`. The donut totals 36, the "Open matters"
/// stat card's value: one fixture, every view agreeing.
const PRACTICE_MIX: &[(&str, f64)] = &[
    ("Estate planning", 12.0),
    ("LLC formation", 9.0),
    ("Tenant defense", 7.0),
    ("Annual report", 5.0),
    ("Immigration", 3.0),
];

fn practice_mix_series() -> Series {
    Series::new(
        "Matters by practice",
        2,
        PRACTICE_MIX
            .iter()
            .map(|(label, count)| SeriesPoint::new(*label, *count))
            .collect(),
    )
}

/// Where the last 30 days of new intake came from — the bar chart's fixture.
const INTAKE_SOURCES: &[(&str, f64)] = &[
    ("Referral", 14.0),
    ("Web search", 11.0),
    ("Social", 6.0),
    ("Walk-in", 4.0),
];

fn intake_source_series() -> Series {
    Series::new(
        "New intake by source",
        3,
        INTAKE_SOURCES
            .iter()
            .map(|(label, count)| SeriesPoint::new(*label, *count))
            .collect(),
    )
}

/// One stat-card fixture: the headline, the delta versus the prior period,
/// and the direction the caller judges (a falling backlog counts as up).
struct StatFixture {
    label: &'static str,
    value: &'static str,
    delta: &'static str,
    tone: DeltaTone,
    spark: &'static [(&'static str, f64)],
}

const SPARK_OPEN: &[(&str, f64)] = &[
    ("10-23", 11.0),
    ("10-24", 12.0),
    ("10-25", 10.0),
    ("10-26", 12.0),
    ("10-27", 14.0),
    ("10-28", 13.0),
    ("10-29", 16.0),
    ("10-30", 15.0),
];

const SPARK_INTAKE: &[(&str, f64)] = &[
    ("10-24", 4.0),
    ("10-25", 2.0),
    ("10-26", 3.0),
    ("10-27", 5.0),
    ("10-28", 2.0),
    ("10-29", 6.0),
    ("10-30", 4.0),
];

const SPARK_FILING: &[(&str, f64)] = &[
    ("10-23", 6.0),
    ("10-24", 5.0),
    ("10-25", 5.0),
    ("10-26", 4.0),
    ("10-27", 5.0),
    ("10-28", 4.0),
    ("10-29", 4.0),
    ("10-30", 3.0),
];

/// Four tiles a dashboard leads with. The third demonstrates the delta
/// contract: "−1" unanswered messages is good news, so the caller passes
/// [`DeltaTone::Up`] — the direction is the caller's judgment, not the
/// value's sign.
const STAT_FIXTURES: &[StatFixture] = &[
    StatFixture {
        label: "Open matters",
        value: "36",
        delta: "+3",
        tone: DeltaTone::Up,
        spark: SPARK_OPEN,
    },
    StatFixture {
        label: "New intake (30 days)",
        value: "35",
        delta: "+9",
        tone: DeltaTone::Up,
        spark: SPARK_INTAKE,
    },
    StatFixture {
        label: "Unanswered messages",
        value: "2",
        delta: "-1",
        tone: DeltaTone::Up,
        spark: SPARK_INTAKE,
    },
    StatFixture {
        label: "Median days to first filing",
        value: "4",
        delta: "±0",
        tone: DeltaTone::Flat,
        spark: SPARK_FILING,
    },
];

fn stat_series(spark: &[(&str, f64)]) -> Vec<SeriesPoint> {
    spark
        .iter()
        .map(|(label, value)| SeriesPoint::new(*label, *value))
        .collect()
}

/// The dashboard showcase: the chart family assembled into the composition a
/// dashboard page copies — a stat row, a two-thirds line chart beside a
/// one-third donut, period chips, and the same fixture rows in a
/// [`DataTable`]. Every public chart component renders here (the sparkline
/// inside its `StatCard`, the `ChartFrame` inside every chart).
#[component]
fn DashboardShowcase() -> Element {
    let mut period = use_signal(DashboardPeriod::default);
    let line_series = intake_series(period.read().intake_rows());

    rsx! {
        section { id: "dashboard",
            h2 { "Dashboard" }
            p {
                "The chart family assembled into the composition a dashboard page copies: \
                 a stat row, a two-thirds line chart beside a one-third donut, period chips, \
                 and the fixture rows in a "
                code { "DataTable" }
                ". The chips hold a client-side signal, so a click swaps the buckets \
                 without a round trip; the server renders the month default, so the \
                 composition is complete in the pre-hydration HTML."
            }
            div { class: "nav-chart__filters", role: "group", "aria-label": "Line chart period",
                for choice in [DashboardPeriod::Day, DashboardPeriod::Month] {
                    button {
                        class: "nav-chart__filter-chip",
                        "aria-pressed": "{period() == choice}",
                        onclick: move |_| period.set(choice),
                        "{choice.label()}"
                    }
                }
            }
            div { class: "design-dashboard-grid",
                div { class: "design-dashboard-grid__main",
                    LineChart {
                        title: "Intake over time".to_string(),
                        description: "Signed retainers and open matters per period.".to_string(),
                        series: line_series,
                        area: true,
                    }
                }
                div { class: "design-dashboard-grid__aside",
                    DonutChart {
                        title: "Matters by practice".to_string(),
                        description: "Every open matter, by the practice area it belongs to.".to_string(),
                        series: practice_mix_series(),
                    }
                }
            }
            div { class: "design-dashboard-stats",
                for stat in STAT_FIXTURES {
                    StatCard {
                        label: stat.label.to_string(),
                        value: stat.value.to_string(),
                        delta: Some(stat.delta.to_string()),
                        delta_tone: stat.tone,
                        sparkline: Some(stat_series(stat.spark)),
                    }
                }
            }
            BarChart {
                title: "New intake by source".to_string(),
                description: "Where the last 30 days of new intake came from.".to_string(),
                series: intake_source_series(),
                horizontal: true,
            }
            h3 { "The donut's rows, in the DataTable" }
            p {
                "The table and the donut read one fixture, so the chart-and-table \
                 pairing answers the same numbers — a dashboard never makes you \
                 reconcile its drawing with its data."
            }
            DataTable {
                columns: vec![
                    Column::fixed("practice", "Practice area"),
                    Column::fixed("matters", "Open matters"),
                ],
                // Fixed columns on purpose: the fixture is synthetic, and a
                // sort anchor would navigate to a `?sort=` the route
                // pre-handler `400`s (only the demo table's keys are
                // advertised).
                sort: SortState::parse(None),
                base_path: "/design".to_string(),
                for (label, count) in PRACTICE_MIX {
                    tr { key: "{label}",
                        td { "{label}" }
                        td { "{count}" }
                    }
                }
            }
        }
    }
}

/// The brand tokens the gallery previews, each drawn from its own `--nav-*`
/// custom property. The swatch chip resolves the token at paint time, so this
/// page shows the *running deploy's* brand rather than a hard-coded ramp — the
/// property that lets every brand share one component surface.
const SWATCH_TOKENS: &[&str] = &[
    "--nav-color-primary",
    "--nav-color-primary-hover",
    "--nav-color-primary-active",
    "--nav-color-link",
    "--nav-color-surface",
    "--nav-color-surface-raised",
    "--nav-color-surface-subtle",
    "--nav-color-border",
    "--nav-color-success",
    "--nav-color-danger",
    "--nav-color-warning",
];

/// The icons on the gallery, each with the label it reads as when meaningful.
const ICONS: &[(IconName, &str)] = &[
    (IconName::LibraScales, "Litigation"),
    (IconName::StarFill, "Featured"),
    (IconName::ShieldFillCheck, "Verified"),
    (IconName::PencilSquare, "Edit"),
    (IconName::Trash3Fill, "Delete"),
    (IconName::Eye, "View"),
    (IconName::Github, "GitHub"),
    (IconName::Diagram3Fill, "Structure"),
    (IconName::CheckLg, "Done"),
    (IconName::XLg, "Dismiss"),
    (IconName::CheckCircleFill, "Answered"),
    (IconName::Circle, "Not answered"),
    (IconName::CaretRightFill, "Current"),
];

/// The `/design` gallery component.
#[allow(non_snake_case)]
pub fn DesignGallery() -> Element {
    let resource = use_server_future(design_chrome)?;
    let (chrome, aster_asset_href, brands) = match &*resource.read() {
        Some(Ok(content)) => content.clone(),
        _ => return rsx! {},
    };
    let header = rsx! {
        crate::public_chrome::PublicHeader { chrome: chrome.clone(), menu_id: "design-site-menu".to_string() }
    };
    rsx! {
        document::Title { "{chrome.brand_name} | Design system" }
        PublicShell {
            header,
            footer: rsx! { crate::public_chrome::PublicFooter { chrome: chrome.clone() } },
            main_landmark: false,
            DesignGalleryContent { chrome, aster_asset_href, brands }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BrandPreview {
    name: String,
    logo: String,
    href: String,
    typeface: String,
    palette: String,
    logo_surface: String,
    colors: [String; 3],
}

#[cfg(feature = "server")]
fn design_brands() -> Vec<BrandPreview> {
    use views::brand::{BrandKey, DEFAULT_BRANDING};

    [
        BrandKey::Vesta,
        BrandKey::Daybridge,
        BrandKey::Neon,
        BrandKey::GuiebShook,
    ]
    .into_iter()
    .map(|key| {
        let brand = key.resolve_branding(&DEFAULT_BRANDING);
        let palette = key.default_palette();
        let scheme = palette.light;
        BrandPreview {
            name: brand.firm.site_name.to_string(),
            logo: brand.firm.logo_href.to_string(),
            href: key.public_home_href(),
            typeface: key.default_typeface().label.to_string(),
            palette: palette.label.to_string(),
            logo_surface: scheme.bg.unwrap_or(scheme.surface_subtle).to_string(),
            colors: [scheme.primary, scheme.link, scheme.surface_subtle].map(str::to_string),
        }
    })
    .collect()
}

#[server]
async fn design_chrome() -> Result<(PublicChrome, String, Vec<BrandPreview>), ServerFnError> {
    Ok((
        crate::public_chrome::firm_public_chrome_from_context().await,
        views::assets::asset_url(views::assets::ASTER_BOARD_KEY),
        design_brands(),
    ))
}

#[component]
fn BrandPreviews(brands: Vec<BrandPreview>) -> Element {
    rsx! {
        section { class: "design-brands", aria_labelledby: "design-brands-title",
            h2 { id: "design-brands-title", "Brand designs" }
            ul { class: "design-brands__grid",
                for brand in brands {
                    li { class: "design-brand-card", key: "{brand.name}",
                        div { class: "design-brand-card__mark", style: "background-color: {brand.logo_surface}",
                            img { src: "{brand.logo}", alt: "", width: "168", height: "64" }
                        }
                        h3 { a { href: "{brand.href}", "{brand.name}" } }
                        p { "{brand.typeface} · {brand.palette}" }
                        ul { class: "design-brand-card__palette", aria_label: "{brand.name} palette",
                            for color in brand.colors {
                                li {
                                    span { class: "design-brand-card__sample", style: "background-color: {color}", aria_hidden: "true" }
                                    code { "{color}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DesignGalleryContent(
    chrome: PublicChrome,
    aster_asset_href: String,
    brands: Vec<BrandPreview>,
) -> Element {
    rsx! {
        document::Stylesheet { href: THEME_STYLESHEET_HREF }
        // The social-share preview tags hoist into <head>, resolved from the
        // request's branding so each host emits its own identity.
        SocialMetaSection {}
        main { id: "design", class: "nav-theme design-gallery",
            GalleryIntro {}
            BrandPreviews { brands }
            crate::astrology_chart::AstrologyChartDesign {}
            crate::astrocartography::AstrocartographyDesign { aster_asset_href }

            ContractsSection {}
            PaletteSection {}
            IconsSection {}
            DashboardShowcase {}

            section {
                h2 { "Cards" }
                div { class: "design-cards",
                    Card {
                        header: rsx! { "Plain card" },
                        p { "The shared surface — a header band, a body, and an optional footer." }
                    }
                    Card {
                        highlighted: true,
                        header: rsx! { "Recommended" },
                        p { "The brand anchor treatment for a \"this one\" card." }
                    }
                    Card {
                        footer: rsx! {
                            a { href: "/design", "Footer action" }
                        },
                        p { "A card with a footer band for secondary actions." }
                    }
                }
            }

            AccordionSection {}
            TabsSection {}

            section {
                h2 { "Toasts" }
                div { class: "design-toasts",
                    Toast { message: "Sign in to continue.".to_string(), tone: ToastTone::Danger }
                    Toast { message: "Your draft was saved.".to_string(), tone: ToastTone::Primary }
                    Toast { message: "Matter opened.".to_string(), tone: ToastTone::Success }
                    Toast { message: "Heads up — review pending.".to_string(), tone: ToastTone::Warning }
                }
            }

            section {
                h2 { "Data table" }
                p {
                    "The URL-contract reference: sort state lives in "
                    code { "?sort=" }
                    " and paging in "
                    code { "page[offset]" }
                    ", both as real anchors, so the table works before hydration and for \
                     crawlers. A click on a sortable header navigates; the server re-sorts \
                     and re-renders. A "
                    code { "?sort=" }
                    " naming an unadvertised field returns "
                    code { "400" }
                    "."
                }
                DemoTableSection {}
            }

            RowActionsShowcase {}
            ConfirmDeleteShowcase {}
            PricingShowcase {}
            TestimonialShowcase {}
            BandShowcase {}
            IdentityShowcase {}
            DisclaimerShowcase {}
            ClientPreviewShowcase {}
            SampleMattersShowcase {}
            CopyRunsShowcase {}
            ResourceMarkShowcase {}
            CatalogHeroShowcase {}
            SiteHeaderShowcase { chrome: chrome.clone() }
            SiteFooterShowcase { chrome: chrome.clone() }
            PublicShellShowcase { chrome: chrome.clone() }
            FocusSetShowcase {}
            ProgressShowcase {}
            MatterPrimitivesShowcase {}
            NotationDocumentShowcase {}
            SignatureSealShowcase {}
            QuestionStageShowcase {}
            FormShowcase {}
            PeopleListShowcase {}
            AppNavbarShowcase {}
            AppProfileMenuShowcase {}
            NavigatorChromeShowcase {}
            NavigationShowcase {}
            SnippetsSection {}
        }
    }
}
/// The gallery's intro copy and section navigation.
#[component]
fn GalleryIntro() -> Element {
    rsx! {
        h1 { "Design system" }
        p {
            "The firm's living design system, rendered through Dioxus. Every \
             block below is the real component the pages use, styled by the \
             Dioxus Components theme — no Bootstrap. Dark mode follows your \
             OS setting through "
            code { "prefers-color-scheme" }
            ", with no pre-paint script."
        }
        nav { class: "design-astrology-links", "aria-label": "Gallery sections",
            a { href: "#dashboard", "Dashboard" }
            a { href: "#astrology-chart", "Chart wheel" }
            a { href: "#astrocartography", "Global map & line overlays" }
        }
    }
}

/// The three contracts the Dioxus Components theme carries, stated on the page
/// a contributor actually reads before adding a component. Each is enforced by
/// a test, named here so the reader can find the gate rather than trust prose.
#[component]
fn ContractsSection() -> Element {
    rsx! {
        section {
            h2 { "The three contracts" }
            ul {
                li {
                    strong { "The leaf rule." }
                    " A themed component imports no application module — no router, no session, \
                     no application state, no data access. It takes data and callbacks as props. \
                     Enforced by "
                    code { "components_import_no_app_crate" }
                    ", which walks the component sources and fails the build on a forbidden \
                     import. A boundary that lives only in a document erodes on the first \
                     deadline."
                }
                li {
                    strong { "Injected links." }
                    " A navigable component takes an "
                    code { "href" }
                    " and renders a plain anchor. Nothing here imports a router, which is what \
                     lets these components render a server-only page that ships no hydration \
                     bundle; a client that wants client-side navigation supplies it at the call \
                     site."
                }
                li {
                    strong { "Brand tokens." }
                    " Components emit semantic class names and every colour resolves through a "
                    code { "--nav-*" }
                    " custom property, so every brand shares one surface. A literal colour in a \
                     component pins one brand's identity into code every brand consumes; "
                    code { "components_declare_no_literal_colors" }
                    " fails the build on one."
                }
            }
        }
    }
}

/// The `/app` navbar, at each tier. The gallery supplies the destinations
/// literally and a synthetic mark; a real page resolves both from the request
/// (`crate::app_chrome`) — the viewer's role decides which workspaces appear and
/// the mounted brand decides the mark.
#[component]
fn AppNavbarShowcase() -> Element {
    rsx! {
        section {
            h2 { "Application navbar" }
            p { "A lawyer’s workspace destinations appear in a sidebar on desktop and a bottom bar on mobile." }
            AppNavbar {
                destinations: crate::app_chrome::app_destinations(crate::people::ViewerRole::Lawyer),
                logo: Some(AppLogo {
                    src: "/public/img/logo.svg".to_string(),
                    href: "/".to_string(),
                    brand_name: "Example Law".to_string(),
                }),
            }
        }
    }
}

/// The top-right avatar disclosure used by every authenticated application
/// route. This is the production [`AppNavbar`] with the smallest menu, so the
/// gallery shows the actual keyboard-friendly `details` interaction rather
/// than a static imitation.
#[component]
fn AppProfileMenuShowcase() -> Element {
    rsx! {
        section {
            h2 { "Application profile menu" }
            p {
                "The circular avatar is the always-visible trigger. Opening it reveals the "
                "viewer's Projects destination and Sign out action without requiring client-side "
                "JavaScript. The real route redirects an uploaded firm-tier public avatar URL, streams a private "
                "client avatar, or serves an initials fallback from the authenticated session."
            }
            nav { class: "lawyer-nav", "aria-label": "Profile example",
                AppProfileMenu {
                    shortcuts: false,
                    destinations: vec![
                        crate::components::AppNavLink::new("Projects", "/app/projects"),
                        crate::components::AppNavLink::new("Sign out", "/auth/logout"),
                    ],
                }
            }
        }
    }
}

/// The current operator's verified public affiliations.
fn demo_memberships(chrome: &PublicChrome) -> Vec<FooterMembership> {
    chrome
        .memberships
        .iter()
        .map(|membership| FooterMembership {
            label: membership.label.clone(),
            standing: membership.standing.clone(),
            href: membership.href.clone(),
            logo_href: membership.logo_href.clone(),
        })
        .collect()
}

/// The unified Navigator shell — prepared, but not yet adopted by any real
/// `/app` page. The eight real pages render `AppNavbar` (see
/// `AppNavbarShowcase` above) instead; this shell exists so a page migrating onto it has something to
/// render against. The gallery supplies a synthetic host-aware footer and a
/// selected lawyer destination; an adopting route would resolve the same
/// model from the authenticated request.
#[component]
fn NavigatorChromeShowcase() -> Element {
    rsx! {
        section {
            h2 { "Unified Navigator chrome (not yet adopted)" }
            p {
                "A prepared global navbar and footer for authenticated surfaces — not what the "
                "real /app pages render today. Those render "
                code { "AppNavbar" }
                " directly and carry no footer. A page that adopts this shell would "
                "supply the same destinations, active state, and host-specific legal/release "
                "footer content."
            }
            div { class: "navigator-chrome-showcase",
                // The gallery already owns the page's `<main>` landmark, so the
                // preview renders the shell's content region as a plain element
                // rather than nesting a second `<main>` inside it.
                NavigatorShell {
                    main_landmark: false,
                    navbar: rsx! {
                        NavigatorNavbar {
                            brand_name: "Neon Law Navigator".to_string(),
                            brand_href: "/app/projects".to_string(),
                            destinations: vec![
                                NavigatorDestination::new("Portal", "/app/projects", false),
                                NavigatorDestination::new("Lawyer", "/app/lawyer", true),
                                NavigatorDestination::new("Admin", "/app/admin", false),
                            ],
                        }
                    },
                    footer: rsx! {
                        NavigatorFooter {
                            legal_attribution: "Legal services rendered by Example Firm PLLC."
                                .to_string(),
                            release_label: "Navigator 26.7.26".to_string(),
                            links: vec![
                                NavigatorFooterLink::new("Privacy", "/privacy"),
                                NavigatorFooterLink::new("Terms", "/terms"),
                            ],
                        }
                    },
                    div { class: "navigator-chrome-showcase__content",
                        h3 { "Lawyer workspace" }
                        p { "The page body stays route-specific inside the shared frame." }
                    }
                }
            }
        }
    }
}

/// The request's social-share identity: brand name plus the absolute logo URL
/// for `og:image`. Plain, wasm-safe fields so it crosses the server→client
/// boundary; the client build calls the generated stub.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct SocialBranding {
    pub site_name: String,
    pub image: String,
    /// The canonical board resolved through the same public asset lane as Vesta.
    pub aster_image: String,
    /// The resolved brand's tokens stylesheet href, so `/design` paints each
    /// swatch from the host's own palette rather than always the default's —
    /// the whole point of the gallery being able to show a second brand's
    /// identity "for free."
    pub tokens_href: String,
}

/// Resolve the request's injected public identity so each host's gallery uses
/// its own site name, absolute share image, and brand tokens.
#[server]
pub async fn design_social_branding() -> Result<SocialBranding, ServerFnError> {
    let chrome = crate::public_chrome::firm_public_chrome_from_context().await;
    Ok(SocialBranding {
        site_name: chrome.brand_name,
        image: chrome.social_image,
        aster_image: views::assets::asset_url(views::assets::ASTER_BOARD_KEY),
        tokens_href: chrome.tokens_href,
    })
}

/// The social-share preview tags, resolved from the deploy's branding and
/// hoisted into `<head>` during SSR. Its own section so the branding server
/// function suspends only this subtree; if branding cannot resolve, the rest of
/// the gallery still renders (the tags are a progressive enhancement).
#[component]
fn SocialMetaSection() -> Element {
    let resource = use_server_future(design_social_branding)?;
    let branding = match &*resource.read() {
        Some(Ok(branding)) => branding.clone(),
        // The tags are a progressive enhancement; if branding can't resolve,
        // render the gallery without them rather than failing.
        _ => return rsx! {},
    };
    rsx! {
        document::Stylesheet { href: "{branding.tokens_href}" }
        SocialMeta {
            title: format!("{} | Design system", branding.site_name),
            description: format!("{}'s living Dioxus design system.", branding.site_name),
            site_name: branding.site_name.clone(),
            image: branding.image,
        }
    }
}

/// The row-actions cell — the compact view/edit/delete control an admin table
/// row carries. Inline-SVG glyphs, theme buttons, a native `POST` delete (no
/// HTMX), and ARIA labels disambiguated by the row's identity.
#[component]
fn RowActionsShowcase() -> Element {
    rsx! {
        section {
            h2 { "Row actions" }
            p {
                "The per-row control cluster for an admin list. The glyphs are decorative inline \
                 SVG; each button's "
                code { "aria-label" }
                " carries the row's identity (\"Delete libra@example.com\"), and the delete is a \
                 native "
                code { "POST" }
                " form — no HTMX, no inline confirm handler (the strict "
                code { "script-src" }
                " forbids it)."
            }
            div { class: "nav-table-wrap",
                table { class: "nav-table",
                    thead { tr { th { scope: "col", "Person" } th { scope: "col", class: "nav-table__end", "" } } }
                    tbody {
                        tr {
                            td { "Libra Client " span { class: "nav-muted", "<libra@example.com>" } }
                            td { class: "nav-table__end",
                                // The demo controls point back at the GET-only `/design`
                                // gallery rather than at real lawyer routes: the view/edit
                                // links navigate to the gallery and the delete form submits
                                // with GET instead of POSTing a fake CSRF token into a
                                // protected (or unregistered) lawyer endpoint. The component
                                // still defaults `delete_method` to `post` for production.
                                RowActions {
                                    view_href: "/design".to_string(),
                                    edit_href: "/design".to_string(),
                                    delete_action: "/design".to_string(),
                                    delete_method: "get".to_string(),
                                    row_label: "libra@example.com".to_string(),
                                }
                            }
                        }
                        tr {
                            td { "Read-only row" }
                            td { class: "nav-table__end",
                                RowActions { view_href: "/design".to_string(), row_label: "the Atlas matter".to_string() }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The destructive-action confirmation card. An inline `confirm()` is
/// CSP-forbidden on the Dioxus pages, so the confirmation is a server-rendered
/// surface — a native-`POST` Confirm plus a Cancel link, no JS.
#[component]
fn ConfirmDeleteShowcase() -> Element {
    rsx! {
        section {
            h2 { "Confirm delete" }
            p {
                "A dedicated confirmation surface for destructive actions. The Confirm button is a \
                 native "
                code { "POST" }
                " to the real delete endpoint; Cancel is a plain link back. No inline "
                code { "confirm()" }
                " (the strict "
                code { "script-src" }
                " forbids it), so a stray click can't fire the delete."
            }
            // `/design` is a GET-only route, so the demo Confirm submits with
            // GET to navigate back to the gallery rather than POST into a 405.
            // The component still defaults `confirm_method` to `post` for the
            // production delete surfaces.
            ConfirmDelete {
                title: "Delete person".to_string(),
                message: "Delete libra@example.com? This cannot be undone.".to_string(),
                confirm_action: "/design".to_string(),
                confirm_method: "get".to_string(),
                cancel_href: "/design".to_string(),
            }
        }
    }
}

/// The pricing / offer cards section.
#[component]
fn PricingShowcase() -> Element {
    let booking_url = "/consultation".to_string();
    let cards = vec![
        PricingCard {
            title: "LLC formation".to_string(),
            price: "$1,000".to_string(),
            cadence: None,
            blurb: "For getting a business off the ground.".to_string(),
            features: vec![
                "Attorney-drafted articles".to_string(),
                "Registered-agent setup".to_string(),
            ],
            cta_label: "Book Consultation".to_string(),
            cta_href: booking_url.clone(),
            featured_label: Some("$1,000, once".to_string()),
            day_rate: None,
        },
        PricingCard {
            title: "Living trust".to_string(),
            price: "$3,500".to_string(),
            cadence: None,
            blurb: "For planning your legacy.".to_string(),
            features: vec![
                "Attorney-drafted trust".to_string(),
                "Funding guidance".to_string(),
            ],
            cta_label: "Book Consultation".to_string(),
            cta_href: booking_url,
            featured_label: Some("$3,500, once".to_string()),
            day_rate: None,
        },
    ];
    rsx! {
        section {
            h2 { "Pricing cards" }
            PricingSection { cards, cols_lg: 2 }
        }
    }
}

/// The testimonial cards section.
#[component]
fn TestimonialShowcase() -> Element {
    rsx! {
        section {
            h2 { "Testimonials" }
            TestimonialSection {
                heading: "Testimonials".to_string(),
                lead: String::new(),
                cards: Vec::new(),
            }
            TestimonialCards { cards: Vec::new() }
        }
    }
}

/// The two newest shapes in the marketing [`crate::marketing_page::Band`]
/// vocabulary, rendered through the production components the pages mount:
/// a stat grid whose every figure carries its qualifier, and an attributed
/// testimonial run.
#[component]
fn BandShowcase() -> Element {
    rsx! {
        section {
            h2 { "Marketing bands" }
            p {
                "The marketing pages are ordered "
                code { "Band" }
                " data, and these are the two newest shapes in that vocabulary — the "
                "same components a page renders, shown with sample content. A stat never "
                "renders without its qualifier, and a review never renders without its "
                "attribution."
            }
            h3 { "Stats" }
            StatGrid {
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
                    StatEntry {
                        value: "No upfront".to_string(),
                        label: "fees to start".to_string(),
                        note: "we are paid from the recovery".to_string(),
                    },
                ],
            }
            h3 { "Priced path" }
            p {
                "A steps band whose items carry a price renders as one path of stages, "
                "each with its price tag. Steps that name the steps they follow also draw "
                "the stages as a graph. Daybridge and Vesta publish their prices this way."
            }
            Bands {
                items: vec![
                    Band::Steps {
                        anchor: "priced-path".to_string(),
                        overline: "2027 prices".to_string(),
                        heading: "Each stage, priced".to_string(),
                        description: None,
                        on_ramp: None,
                        tabs: Vec::new(),
                        items: vec![
                            priced_step("uncontested", &[], "Uncontested", Some("$500"), "Papers and filing steps."),
                            priced_step("contested", &[], "Contested", Some("$10,000"), "Through the final judgment."),
                            priced_step("trial", &["contested"], "Trial", Some("$2,500"), "Each day in the courtroom."),
                            priced_step("judgment", &["uncontested", "contested", "trial"], "Final judgment", None, "Where every path ends."),
                        ],
                    },
                ],
            }
            h3 { "Testimonials" }
            TestimonialSection {
                heading: "What clients say".to_string(),
                lead: "In their own words.".to_string(),
                cards: vec![
                    TestimonialCard {
                        quote: "They opened my matter in a day.".to_string(),
                        attribution: "Aries Ram".to_string(),
                        detail: Some("LLC formation".to_string()),
                        profile_image_url: None,
                        product_label: None,
                    },
                    TestimonialCard {
                        quote: "They read the file before we met.".to_string(),
                        attribution: "Taurus Bull".to_string(),
                        detail: Some("Due process filing".to_string()),
                        profile_image_url: None,
                        product_label: None,
                    },
                ],
            }
        }
    }
}

/// One sample stage for the priced-path specimen.
fn priced_step(id: &str, after: &[&str], title: &str, price: Option<&str>, body: &str) -> Step {
    Step {
        title: title.to_string(),
        body: vec![vec![Run::plain(body)]],
        image: None,
        price: price.map(str::to_string),
        cadence: price.map(|_| "flat fee".to_string()),
        id: Some(id.to_string()),
        after: after.iter().map(ToString::to_string).collect(),
        details: Vec::new(),
    }
}

/// Identity illustrations: profile avatars and the canonical Aster character.
#[component]
fn IdentityShowcase() -> Element {
    rsx! {
        section {
            h2 { "Avatar" }
            p {
                "An uploaded image when one is set, or the person's initials otherwise — "
                "shared by the application profile menu, testimonial cards, and the admin Person "
                "avatar upload preview."
            }
            div { class: "design-avatars", style: "display:flex; gap:1rem; align-items:center;",
                Avatar {
                    name: "Aquarius Lumen".to_string(),
                    image_url: None,
                    size: 56,
                    class: "design-avatar".to_string(),
                }
                Avatar {
                    name: "Gemini Hollow".to_string(),
                    image_url: Some("/images/testimonial.webp".to_string()),
                    size: 56,
                    class: "design-avatar".to_string(),
                }
            }
        }
        AsterShowcase {}
    }
}

/// The canonical character component, supplied through the public asset resolver.
#[component]
fn AsterShowcase() -> Element {
    let resource = use_server_future(design_social_branding)?;
    let source = match &*resource.read() {
        Some(Ok(branding)) => branding.aster_image.clone(),
        _ => return rsx! {},
    };
    rsx! {
        section {
            h2 { "Aster artwork" }
            p { "The original approved character, framed from one canonical board. The illustration is decorative; adjacent text names Aster." }
            div { style: "width:min(100%,14rem);",
                AsterArtwork { src: source, pose: AsterPose::Standing, class: "design-aster" }
            }
        }
    }
}

/// The legal disclaimer partial.
#[component]
fn DisclaimerShowcase() -> Element {
    rsx! {
        section {
            h2 { "Legal disclaimer" }
            LegalBlueprintDisclaimer {}
        }
    }
}

/// The public page shell — the skeleton every public page wraps its content in,
/// composing the site header, a `main` content region, and the footer legal
/// strip. Rendered in preview mode (`main_landmark: false`) so it does not nest
/// a second `<main>` inside the gallery's own landmark.
#[component]
fn PublicShellShowcase(chrome: PublicChrome) -> Element {
    rsx! {
        section {
            h2 { "Public page shell" }
            p {
                "The skeleton every public page wraps its content in: the "
                "site header, a "
                code { "main" }
                " region, and the footer legal strip, resolved from the process brand."
            }
            div { class: "public-shell-showcase",
                PublicShell {
                    main_landmark: false,
                    header: rsx! {
                        SiteHeader {
                            brand_name: chrome.brand_name.clone(),
                            home_href: chrome.home_href.clone(),
                            logo_href: chrome.logo_href.clone(),
                            destinations: chrome.destinations.iter().map(|link|
                                SiteNavLink::new(link.label.clone(), link.href.clone())).collect(),
                            // Each gallery header holds its own disclosure state.
                            menu_id: "design-shell-menu".to_string(),
                        }
                    },
                    footer: rsx! {
                        SiteFooterLegal {
                            copyright_holder: chrome.legal_entity.clone(),
                            disclaimer: "This site is attorney advertising. Prior results do not \
                                         guarantee a similar outcome."
                                .to_string(),
                            copyright_year: chrome.copyright_year,
                        }
                    },
                    h3 { "Page content" }
                    p { "Each page renders its own body here inside the shared frame." }
                }
            }
        }
    }
}

/// The toggle a firm-side reader uses to read a matter as its client sees it.
#[component]
fn ClientPreviewShowcase() -> Element {
    rsx! {
        section {
            id: "client-preview",
            h2 { "Client preview" }
            p {
                "A lawyer on a matter opens either client rendering in its own tab. Nobody's \
                 session changes; the page only picks a lens, and the visit is logged."
            }
            crate::client_preview::ClientPreviewToggle {
                path: crate::client_preview::PORTAL_PATH.to_string(),
                code: "sample-transactional".to_string(),
            }
        }
    }
}

/// The site-wide notice a deployment holding invented matters publishes.
///
/// Shown here so the accessibility gate audits its contrast: the ground and
/// ink are the one token pair in `tokens.css` that does *not* flip between
/// themes, because a reader must not be able to miss this because their OS is
/// in dark mode.
#[component]
fn SampleMattersShowcase() -> Element {
    rsx! {
        section {
            h2 { "Sample-matter banner" }
            p {
                "A deployment whose matters are invented says so on every page. It is \
                 injected into every HTML response rather than rendered per page, because \
                 the pages that carried it would teach a reader to trust its absence on \
                 the ones that did not — the error pages above all."
            }
            SampleMattersBanner {}
        }
    }
}

/// Run-marked prose: the shape the firm's practice copy is authored in, where
/// emphasised phrases are data rather than markup baked into a string.
#[component]
fn CopyRunsShowcase() -> Element {
    rsx! {
        section {
            h2 { "Run-marked prose" }
            p {
                "Marketing copy arrives as runs — plain text with the emphasised \
                 phrases marked — so the emphasis survives a copy edit and never \
                 becomes HTML inside a content string."
            }
            RunParagraph {
                class: "design-copy-runs".to_string(),
                runs: wire_runs(vec![
                    ("The firm takes ".to_string(), false),
                    ("complex commercial litigation".to_string(), true),
                    (
                        " and flat-fee transactional work, priced through ".to_string(),
                        false,
                    ),
                    ("one conversation".to_string(), true),
                    (".".to_string(), false),
                ]),
            }
        }
    }
}

/// The vendor marks that open a matter's collaboration-resource rows.
///
/// Shown with the label each one actually ships beside, because the label is
/// what carries the row's meaning: the mark says *which service* and the label
/// says *which audience*. A reader auditing this section should see that no
/// mark is asked to convey "private" or "shared" on its own.
///
/// These are the one exception to the theme's no-literal-colour rule — a
/// vendor's own colours are not ours to re-theme per deployment brand. See
/// `webapp::components::resource_mark`.
#[component]
fn ResourceMarkShowcase() -> Element {
    rsx! {
        section {
            h2 { "Resource marks" }
            p {
                "The matter workbench links out to the places work happens. Each \
                 row opens on the service's own mark so the links are told apart \
                 by shape before a word is read, and the label names the audience \
                 the mark cannot show."
            }
            ul { class: "project-resources__list",
                for (mark, label) in [
                    (ResourceMark::Slack, "Private Slack channel"),
                    (ResourceMark::Notion, "Private Notion page"),
                    (ResourceMark::GoogleDrive, "Private Google Drive"),
                    (ResourceMark::Calendar, "Matter calendar"),
                ] {
                    li { key: "{mark.name()}", class: "project-resources__row",
                        span { class: "project-resources__link",
                            ResourceMarkGlyph {
                                mark,
                                class: "project-resources__mark".to_string(),
                            }
                            span { class: "project-resources__label", "{label}" }
                        }
                    }
                }
            }
            ul { class: "project-resources__list",
                li { class: "project-resources__row",
                    span { class: "project-resources__link",
                        GitRepositoryGlyph { class: "project-resources__mark".to_string() }
                        span { class: "project-resources__label", "Source repository" }
                    }
                }
                li { class: "project-resources__row",
                    span { class: "project-resources__link",
                        WebGraphGlyph { class: "project-resources__mark".to_string() }
                        span { class: "project-resources__label", "Relationship graph" }
                    }
                }
            }
        }
    }
}

/// The catalog hero workshop and presentation pages open with.
///
/// This is the one showcase that renders a second `<h1>` on the gallery page:
/// the hero *is* a page's first-level heading, so showing it faithfully means
/// showing that. WCAG A/AA does not restrict a document to one `<h1>` (the
/// one-h1 rule axe carries is best-practice, outside the tags the gate runs),
/// and rendering it with a downgraded heading would audit a component that
/// does not ship.
#[component]
fn CatalogHeroShowcase() -> Element {
    rsx! {
        section {
            h2 { "Workshop and presentation hero" }
            CatalogHero {
                eyebrow: "For the hackers".to_string(),
                title: "Rust in Peace".to_string(),
                lede: "How the firm uses Rust to improve access to justice — \
                       deterministic workflows from law, one attorney-gated step at a \
                       time."
                    .to_string(),
            }
        }
    }
}

/// The public site header — the brand mark and the primary marketing nav, with
/// the active page marked. The gallery shows the signed-in variant so both the
/// primary destinations and the trailing utility group are visible.
#[component]
fn SiteHeaderShowcase(chrome: PublicChrome) -> Element {
    let mut destinations: Vec<_> = chrome
        .destinations
        .iter()
        .map(|link| SiteNavLink::new(link.label.clone(), link.href.clone()))
        .collect();
    destinations.push(SiteNavLink::new("Design", "/design").current());
    rsx! {
        section {
            h2 { "Site header" }
            SiteHeader {
                brand_name: chrome.brand_name.clone(),
                home_href: chrome.home_href.clone(),
                logo_href: chrome.logo_href.clone(),
                destinations,
                utility: vec![SiteNavLink::new("Portal", "/app/projects")],
                phone: chrome.firm_phone.clone(),
            }
        }
    }
}

/// The site footer's two bands — the contact band (email CTA, voice line,
/// offices) above the brand-driven legal strip (the copyright that names the
/// regulated entity, the per-attorney bar licences, and the
/// attorney-advertising disclaimer). A deploy that publishes no contact
/// channels renders the legal strip alone.
#[component]
fn SiteFooterShowcase(chrome: PublicChrome) -> Element {
    rsx! {
        section {
            h2 { "Site footer" }
            SiteFooterLegal {
                copyright_holder: chrome.legal_entity.clone(),
                disclaimer: "This site is attorney advertising. Prior results do not \
                             guarantee a similar outcome."
                    .to_string(),
                copyright_year: chrome.copyright_year,
                brand_name: chrome.brand_name.clone(),
                logo_href: chrome.logo_href.clone(),
                // The shipped footer's mark is a link home, so the gallery
                // shows it as one — an unlinked mark here would document a
                // footer no page renders.
                home_href: chrome.home_href.clone(),
                contact_email: "support@example.com".to_string(),
                phone: "+1 555 010 0100".to_string(),
                offices: demo_offices(),
                attorneys: demo_attorneys(),
                // The same destination set as the current operator's footer.
                nav: chrome.footer_links.iter().map(|link| FooterNavLink {
                    label: link.label.clone(),
                    href: link.href.clone(),
                })
                .collect(),
                // The request's affiliations let the gallery audit the same
                // links the page publishes.
                memberships: demo_memberships(&chrome),
                social: demo_social(&chrome),
                // The same release stamp as the outer page footer.
                navigator_version: chrome.navigator_version.clone(),
            }
        }
    }
}

/// The current Brand's verified public profiles.
fn demo_social(chrome: &PublicChrome) -> Vec<FooterSocialLink> {
    chrome
        .social
        .iter()
        .map(|profile| FooterSocialLink {
            network: profile.network.clone(),
            label: profile.label.clone(),
            href: profile.href.clone(),
        })
        .collect()
}

/// Two sample offices for the footer showcase. Synthetic, like every other
/// gallery fixture: the real ones live in `views::brand`. One carries a note so
/// the gallery shows the qualified variant next to the bare one.
fn demo_offices() -> Vec<FooterOffice> {
    [
        ("California", "1 Broadway, Oakland, CA 94607", None),
        (
            "Nevada",
            "2 Virginia St, Reno, NV 89501",
            Some("Bar admission pending"),
        ),
    ]
    .into_iter()
    .map(|(state, address, note)| FooterOffice {
        state: state.to_string(),
        address: address.to_string(),
        map: None,
        note: note.map(str::to_string),
    })
    .collect()
}

/// One sample attorney holding two bar licences, so the showcase shows both the
/// per-attorney line and the multi-licence separator.
fn demo_attorneys() -> Vec<FooterAttorney> {
    vec![FooterAttorney {
        name: "Aquarius Lumen".to_string(),
        licenses: [("California", "100001"), ("Nevada", "100002")]
            .into_iter()
            .map(|(jurisdiction, number)| FooterBarLicense {
                jurisdiction: jurisdiction.to_string(),
                number: number.to_string(),
                license_url: format!("https://example.com/bar/{number}"),
            })
            .collect(),
    }]
}

/// The focus set — Stage, Hero, `ChoiceGroup`, `StepList` (via [`Stepper`]),
/// Stepper — for the page that shows one thing (ENG-455). A Stage holds a
/// three-step intake stepper whose first step is a `ChoiceGroup` of practice
/// areas; every field is server-rendered from `?step=`, so Back and Continue
/// are real navigations rather than client state. Invented data throughout —
/// no client ever named.
#[component]
fn FocusSetShowcase() -> Element {
    let resource = use_server_future(load_focus_set_step)?;
    let step = match &*resource.read() {
        Some(Ok(step)) => *step,
        Some(Err(_)) | None => 1,
    };
    let current = usize::try_from(step.saturating_sub(1)).unwrap_or(0);
    let last = FOCUS_SET_STEPS.len().saturating_sub(1);

    let steps: Vec<StepMeta> = FOCUS_SET_STEPS
        .iter()
        .map(|(id, title)| StepMeta::new(*id, *title))
        .collect();

    rsx! {
        section { id: "focus-set",
            h2 { "One thing at a time" }
            p {
                "The focus set — "
                code { "Stage" }
                ", "
                code { "Hero" }
                ", "
                code { "ChoiceGroup" }
                ", "
                code { "StepList" }
                ", "
                code { "Stepper" }
                " — for a sign-in, one intake question, a decision between two options. \
                 Ported from Navigator UX's "
                code { "Focus.tsx" }
                " so a page reads identically in either stack."
            }
            Stage {
                width: StageWidth::Md,
                fill: false,
                header: rsx! {
                    Hero {
                        eyebrow: rsx! { "Prospective client intake" },
                        title: rsx! { "Tell us about your matter" },
                        lede: rsx! { "Three questions, invented for this specimen, so the right attorney reaches out." },
                        align: HeroAlign::Start,
                        level: HeroLevel::H2,
                    }
                },
                Stepper {
                    steps: steps.clone(),
                    current,
                    label: "Intake progress".to_string(),
                    step_hrefs: focus_set_step_hrefs(),
                    back_href: (current > 0).then(|| format!("/design?step={current}#focus-set")),
                    continue_href: (current < last)
                        .then(|| format!("/design?step={}#focus-set", current + 2)),
                    finish_href: (current >= last).then(|| "/design#focus-set".to_string()),
                    StepperPanel {
                        index: 0,
                        current,
                        title: rsx! { "Which describes your matter?" },
                        ChoiceGroup {
                            legend: rsx! { "Practice area" },
                            legend_hidden: true,
                            name: "design_focus_area".to_string(),
                            columns: 3,
                            required: true,
                            selected: vec!["estate".to_string()],
                            options: vec![
                                ChoiceGroupOption::new("formation", "Business formation")
                                    .description("A new LLC, partnership, or nonprofit."),
                                ChoiceGroupOption::new("estate", "Estate planning")
                                    .description("A will, a trust, or a power of attorney."),
                                ChoiceGroupOption::new("litigation", "Litigation")
                                    .description("A dispute already in motion, or about to be."),
                            ],
                        }
                    }
                    StepperPanel {
                        index: 1,
                        current,
                        title: rsx! { "About you" },
                        description: rsx! { "Invented for this specimen — a real intake asks for a name and a way to reply." },
                        p { "Aquarius Lumen · aquarius@example.com · (555) 010-0100" }
                    }
                    StepperPanel {
                        index: 2,
                        current,
                        title: rsx! { "Review" },
                        description: rsx! { "The last step before the firm hears about it." },
                        p { "Estate planning, for Aquarius Lumen. Finish to send the intake." }
                    }
                }
            }
        }
    }
}

/// One real questionnaire question on the focus set (ENG-503) — the shared
/// chrome both the lawyer walker and client intake render: a `Stage` with a
/// `Hero` header, the full chain as a `StepList`, and the question's own
/// controls inside one real form. Invented data throughout.
#[component]
fn QuestionStageShowcase() -> Element {
    rsx! {
        section { id: "question-stage",
            h2 { "QuestionStage" }
            p {
                "One question, staged — the chrome both real walkers share. "
                "Neither can adopt "
                code { "Stepper" }
                "'s href-driven design: each question is its own request, so "
                "there is exactly one panel to show."
            }
            QuestionStage {
                eyebrow: "Retainer Agreement".to_string(),
                prompt: "What is the entity's name?".to_string(),
                help_text: Some(
                    "Use the legal name on file with the state, invented for this specimen."
                        .to_string(),
                ),
                steps: vec![
                    StepMeta::new("entity", "Entity"),
                    StepMeta::new("address__principal_office", "Principal office"),
                    StepMeta::new("person__client", "Person client"),
                ],
                position: 1,
                total: 3,
                action: "#question-stage".to_string(),
                csrf_token: "design-specimen".to_string(),
                fields: vec![Field::text("Entity name", "value", "")],
            }
        }
    }
}

/// A determinate bar (a questionnaire's position) beside an indeterminate one
/// (an operation with no reportable position) — the two variants `Progress`
/// renders (ENG-502).
#[component]
fn ProgressShowcase() -> Element {
    rsx! {
        section { id: "progress",
            h2 { "Progress" }
            p {
                "A determinate "
                code { "Progress" }
                " reports a position out of a total — the questionnaire walkers use \
                 this for \"step n of N\". An indeterminate one has motion but no \
                 reportable position, for an operation whose length is not known."
            }
            Progress { label: "Intake progress".to_string(), value: Some(2), max: 4, show_value: true }
            Progress { label: "Running the conflicts check".to_string(), value: None }
        }
    }
}

/// The matter-page primitives: the containers, status labels, and lists a
/// headless matter page composes. Every value is synthetic; every colour is a
/// `--nav-*` token, with status carried by the tonal bands rather than the
/// brand hue.
#[component]
fn MatterPrimitivesShowcase() -> Element {
    let feed_posts = vec![
        FeedPost {
            id: "complaint".to_string(),
            date: "2025-12-09".to_string(),
            date_label: "Dec 9, 2025".to_string(),
            actor: "Libra".to_string(),
            role: Some("Counsel for the plaintiff".to_string()),
            initials: "LI".to_string(),
            accent: FeedAccent::Brand,
            kind: Some("Filing".to_string()),
            tone: BadgeTone::Ready,
            title: "Complaint filed".to_string(),
            body: "Filed with the clerk and assigned a case number.".to_string(),
            sources: vec![FeedSource {
                label: "Docket entry".to_string(),
                href: "/design#matter-primitives".to_string(),
            }],
        },
        FeedPost {
            id: "answer".to_string(),
            date: "2026-01-15".to_string(),
            date_label: "Jan 15, 2026".to_string(),
            actor: "Aries".to_string(),
            role: None,
            initials: "AR".to_string(),
            accent: FeedAccent::Warning,
            kind: Some("Deadline".to_string()),
            tone: BadgeTone::Review,
            title: "Answer due".to_string(),
            body: "Twenty-one days from service.".to_string(),
            sources: Vec::new(),
        },
    ];
    rsx! {
        section { id: "matter-primitives",
            h2 { "Matter-page primitives" }
            p {
                "The building blocks of a matter page: a "
                code { "Panel" }
                " to hold a section, a "
                code { "Callout" }
                " for a caveat, toned "
                code { "Badge" }
                "s, facts, a status strip, next steps, an event feed, an empty state, a \
                 link-driven toggle group, and a separator."
            }
            Panel {
                id: "design-panel".to_string(),
                title: "Case summary".to_string(),
                note: "A titled panel names its region by its heading.".to_string(),
                actions: rsx! { Badge { tone: BadgeTone::Active, "Active" } },
                StatusStrip {
                    cells: vec![
                        StatusCell::new("Stage", "Discovery"),
                        StatusCell::new("Next deadline", "May 2").tone(BadgeTone::Review),
                        StatusCell::new("Conflicts", "Cleared").tone(BadgeTone::Ready),
                    ],
                }
                Separator {}
                FactGrid {
                    FactCard { title: "Venue".to_string(), "District court" }
                    FactCard { title: "Filed".to_string(), "December 9" }
                    FactCard { title: "Judge".to_string(), "Not yet assigned" }
                }
            }
            div { class: "design-cards",
                Callout { "An info callout sits on the raised surface." }
                Callout { tone: CalloutTone::Warning, title: "Deadline".to_string(), "Answer due in 21 days." }
                Callout { tone: CalloutTone::Danger, title: "Missing".to_string(), "No signed engagement letter." }
                Callout { tone: CalloutTone::Success, title: "Filed".to_string(), "Accepted by the clerk." }
            }
            p {
                Badge { "Default" }
                " "
                Badge { tone: BadgeTone::Active, "Active" }
                " "
                Badge { tone: BadgeTone::Ready, "Ready" }
                " "
                Badge { tone: BadgeTone::Next, "Next" }
                " "
                Badge { tone: BadgeTone::Review, "Review" }
                " "
                Badge { tone: BadgeTone::Blocked, "Blocked" }
                " "
                Badge { tone: BadgeTone::Source, "Source" }
            }
            PaidIntoPath { account: PaidInto::trust(Some("NV")), total: "$495.00".to_string() }
            p {
                PaidIntoChip { account: PaidInto::trust(Some("NV")) }
                " "
                PaidIntoChip { account: PaidInto::Operating }
            }
            Panel {
                id: "design-next-steps".to_string(),
                title: "Next steps".to_string(),
                ActionList {
                    items: vec![
                        ActionItem::new("Sign the engagement letter").detail("Sent to your email."),
                        ActionItem::new("Upload the lease"),
                        ActionItem::new("Book the consultation"),
                    ],
                }
            }
            Panel {
                id: "design-history".to_string(),
                title: "History".to_string(),
                ToggleGroup {
                    label: "Show".to_string(),
                    options: vec![
                        ToggleOption::new("All", "/design#matter-primitives", true),
                        ToggleOption::new("Filings", "/design#matter-primitives", false),
                        ToggleOption::new("Archived", "/design#matter-primitives", false).disabled(),
                    ],
                }
                Feed { aria_label: "Matter history".to_string(), posts: feed_posts }
                p { "Opened: " LocalTime { at: "2026-11-06T14:29:11-08:00".to_string() } }
            }
            div { class: "nav-panel__actions",
                span { "Toolbar" }
                Separator { orientation: SeparatorOrientation::Vertical }
                span { "Actions" }
            }
            Empty {
                title: "No documents yet".to_string(),
                description: "Uploaded files appear here.".to_string(),
                action: rsx! { a { href: "/design#matter-primitives", "Upload a document" } },
            }
            CiteCheckExample {}
        }
    }
}

/// The design gallery's interactive record citation, using a firm-authored sample page.
#[component]
pub fn CiteCheckExample() -> Element {
    rsx! {
        h3 { "Cite-check view" }
        p { "Open the highlighted passage to read the full source page." }
        CiteCheckView {
            id: "design-cite-check".to_string(),
            draft: CiteCheckSide {
                pane: CiteCheckPane::Draft,
                title: "Draft: Opposition to Motion to Dismiss".to_string(),
                body: "The parties signed a written supply contract (Complaint ¶ 1). The seller says it shipped every month (id. ¶ 2).".to_string(),
            },
            source: CiteCheckSide {
                pane: CiteCheckPane::Source,
                title: "Complaint (Doc. 3)".to_string(),
                body: "¶ 1. The parties signed a written supply contract.".to_string(),
            },
            source_highlight: rsx! {
                CitationHighlight {
                    label: "Complaint, ¶ 1".to_string(),
                    page: 4,
                    image_url: "/public/design/sample-complaint-page.png".to_string(),
                    rects: vec![CitationRect { x: 0.085, y: 0.311, width: 0.581, height: 0.034 }],
                }
            },
            citations: vec![
                CiteCheckCitation {
                    reference: "Complaint ¶ 1, p. 4".to_string(),
                    sentence: "The parties signed a written supply contract.".to_string(),
                    status: CiteCheckStatus::Verified,
                },
                CiteCheckCitation {
                    reference: "Id. ¶ 2".to_string(),
                    sentence: "The seller says it shipped every month.".to_string(),
                    status: CiteCheckStatus::Review,
                },
            ],
        }
    }
}

/// A synthetic pleading body for the notation document specimen: a preamble,
/// a quotation, a hold, lettered subsections, and open terms. Firm-authored
/// fixture prose, never client data.
#[cfg(feature = "server")]
const NOTATION_SAMPLE: &str = "---\ntitle: Opposition to Motion to Dismiss\n---\n\n\
Plaintiff opposes the motion to dismiss filed by the defendant.\n\n\
## 1. Introduction\n\n\
The complaint states a claim for breach of a written supply contract.\n\n\
> The Seller shall deliver the goods by the first business day of each month.\n\n\
## 2. Argument\n\n\
> **A. The contract was formed.** Both parties signed it on `{{custom_datetime__signed_on}}`.\n\
>\n\
> **B. Damages are pleaded.** Plaintiff seeks `{{custom_money__damages}}` from \
{{person__defendant.name}}.\n\n\
[Confirm the hearing date with the clerk before filing.]\n\n\
## 3. Conclusion\n\n\
The motion should be denied.\n";

/// Parse the synthetic body through the same path a matter page uses.
#[server]
// A server function must be `async` (the macro requires it); this one parses
// synchronously, with nothing to await.
#[allow(clippy::unused_async)]
pub async fn load_notation_document_sample() -> Result<NotationDocumentData, ServerFnError> {
    Ok(crate::notation_outline::notation_document(
        &views::harvard_outline::parse(NOTATION_SAMPLE),
    ))
}

/// One notation as one disclosure around its Harvard outline, plus the empty
/// state. The open-term links land on the question list beside it, the way
/// a matter page links each term to the question that answers it.
#[component]
fn NotationDocumentShowcase() -> Element {
    let sample = use_server_future(load_notation_document_sample)?;
    let document = match &*sample.read() {
        Some(Ok(document)) => document.clone(),
        _ => NotationDocumentData::default(),
    };
    let questions = [
        ("custom_money__damages", "Damages sought"),
        ("person__defendant", "Defendant"),
    ];
    let open_terms = questions
        .iter()
        .map(|(question, _)| OpenTermLink {
            question: (*question).to_string(),
            href: format!("#design-question-{question}"),
        })
        .collect::<Vec<_>>();
    rsx! {
        section { id: "notation-document",
            h2 { "Notation document" }
            p {
                "A notation as one "
                code { "<details>" }
                " disclosure with its Harvard outline inside: depth-one units as headings,                  lettered subsections as quotes, holds flagged, open terms highlighted, and a                  path-derived anchor on every unit and paragraph. Works without JavaScript."
            }
            NotationDocument {
                document,
                id: "design-notation-sample".to_string(),
                open: true,
                open_terms,
            }
            h3 { "Questions" }
            ul {
                for (question, label) in questions {
                    li { id: "design-question-{question}", "{label}" }
                }
            }
            NotationDocument {
                document: NotationDocumentData {
                    title: "Engagement letter".to_string(),
                    ..NotationDocumentData::default()
                },
                id: "design-notation-empty".to_string(),
                open: true,
            }
        }
    }
}

/// The navigator-signature seal, beside the notation document it seals: the
/// three states an envelope's evidence produces. The executed state renders
/// the seal mark from the webhook-stamped facts — provider, signer lines
/// with roles and the Firm's bar number, date-times with their time zones,
/// the envelope pointer, and the signed PDF's SHA-256. The awaiting state
/// shows empty labelled signature lines; a declined envelope is marked in
/// words — never a seal.
#[component]
fn SignatureSealShowcase() -> Element {
    rsx! {
        section { id: "signature-seal",
            h2 { "Signature seal" }
            p {
                "The signature-state element a matter page shows on a "
                "Notation with an e-signature envelope: the executed seal "
                "from the webhook's recorded evidence, the empty labelled "
                "signature lines while the envelope is out, and the "
                "declined envelope marked in words. Renders only from "
                "provider-confirmed evidence — never from storage "
                "presence or workflow state alone."
            }
            SignatureSeal {
                seal: SignatureSealData {
                    state: SealState::Signed,
                    provider: "docusign".to_string(),
                    signed_at: Some("2026-06-30T00:00:00Z".to_string()),
                    signers: vec![
                        SealSigner {
                            name: "Avery Client".to_string(),
                            role: SealRole::Client,
                            bar_number: None,
                            signed_at: Some("2026-06-30T17:05:00-07:00".to_string()),
                        },
                        SealSigner {
                            name: "Nicholas Shook".to_string(),
                            role: SealRole::Firm,
                            bar_number: Some("12345".to_string()),
                            signed_at: Some("2026-06-30T17:06:00-07:00".to_string()),
                        },
                    ],
                    envelope_id: Some("env-seal-demo".to_string()),
                    signed_sha256: Some(
                        "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
                            .to_string(),
                    ),
                    signed_href: Some("/design/signature-seal/signed".to_string()),
                    certificate_href: Some("/design/signature-seal/certificate".to_string()),
                }
            }
            SignatureSeal {
                seal: SignatureSealData {
                    state: SealState::Awaiting,
                    provider: "docusign".to_string(),
                    signers: vec![SealSigner {
                        name: "Avery Client".to_string(),
                        role: SealRole::Client,
                        bar_number: None,
                        signed_at: None,
                    }],
                    ..SignatureSealData::default()
                }
            }
            SignatureSeal {
                seal: SignatureSealData {
                    state: SealState::Declined,
                    provider: "docusign".to_string(),
                    ..SignatureSealData::default()
                }
            }
        }
    }
}

/// The create/edit form card. The plain-textarea field kind is the composer for
/// long-form input: the theme ships no rich-text editor.
///
/// The second card shows the rejected state — Rails' `field_with_errors`: the
/// reason sits with the control that caused it, the submitted value survives
/// so nothing is retyped, and the control is `aria-invalid` with the message in
/// its `aria-describedby`. No JavaScript: the handler redirects back with the
/// message and the values.
#[component]
fn FormShowcase() -> Element {
    let search = use_server_future(load_demo_person_search)?;
    let person_search = match &*search.read() {
        Some(Ok(value)) => value.clone(),
        Some(Err(_)) | None => None,
    };
    let fields = vec![
        Field::text("Full name", "name", "").required(),
        Field::color("Primary colour", "design_color", "").required(),
        Field::email("Email", "email", "")
            .autocomplete("email")
            .maxlength(254)
            .help_runs(vec![
                CopyRun {
                    text: "We'll only use this to reply. ".to_string(),
                    emphasis: false,
                    href: None,
                },
                CopyRun {
                    text: "Privacy Policy".to_string(),
                    emphasis: false,
                    href: Some("/privacy".to_string()),
                },
            ]),
        Field::password("Password", "password")
            .autocomplete("new-password")
            .label_link("Forgot your password?", "/auth/password/reset"),
        Field::select(
            "Practice area",
            "area",
            vec![
                Choice::new("formation", "Business formation"),
                Choice::new("estate", "Estate planning"),
                Choice::new("litigation", "Litigation"),
            ],
            Some("estate".to_string()),
        ),
        Field::textarea(
            "How can we help?",
            "message",
            "I'd like to plan my estate.",
            4,
        ),
    ];
    // A control's `id` defaults to its field name, which is right for a page
    // carrying one form and wrong for a page carrying two: this card repeats
    // the `name` and `email` fields above, so without explicit ids the page
    // ships duplicate `id`s and two labels pointing at the same control —
    // `duplicate-id-aria` and `form-field-multiple-labels`, both of which the
    // `/design` component audit reports. Naming them here is also the usage
    // any production page with two form cards has to follow.
    let rejected = vec![
        Field::text("Full name", "name", "Aquarius Lumen")
            .id("rejected-name")
            .required(),
        Field::email("Email", "email", "ada@")
            .id("rejected-email")
            .required()
            .help("We'll only use this to reply.")
            .error("Enter a valid email address."),
    ];
    let people = vec![
        PersonChoice::new("demo-aquarius", "Aquarius Lumen", "aquarius@example.com"),
        PersonChoice::new("demo-leo", "Leo Tidewell", "leo@example.com"),
        PersonChoice::new("demo-pisces", "Pisces Marlowe", "pisces@example.com"),
    ];
    rsx! {
        section {
            h2 { "Form" }
            p { code { "ColorPicker" } " pairs a hex field with a swatch of the colour it holds; only the hex value is submitted." }
            FormCard {
                title: "Contact the firm".to_string(),
                action: "/design".to_string(),
                // `/design` is a GET-only route, so the demo submits with GET to
                // navigate back to the gallery rather than POST into a 405. The
                // component still defaults to `post` for the production forms.
                method: "get".to_string(),
                submit_label: "Send".to_string(),
                heading: crate::components::Heading::H2,
                fields,
            }
            h3 { "Rejected" }
            FormCard {
                title: "Contact the firm".to_string(),
                action: "/design".to_string(),
                method: "get".to_string(),
                submit_label: "Send".to_string(),
                heading: crate::components::Heading::H2,
                fields: rejected,
            }
            h3 { "Person foreign key" }
            p {
                "A native person-id field: the person’s name and email make the choice clear, \
                 while the submitted value remains the foreign-key id. Type a name or email to \
                 narrow the choices; select Filter people to update the list."
            }
            FormCard {
                title: "Person picker".to_string(),
                action: "/design".to_string(),
                method: "get".to_string(),
                submit_label: "Choose person".to_string(),
                heading: crate::components::Heading::H2,
                fields: Vec::new(),
                extra_fields: Some(rsx! {
                    PersonPicker {
                        label: "Client".to_string(),
                        name: "design_person_id".to_string(),
                        blank_label: "— pick a person —".to_string(),
                        people,
                        search: person_search,
                        help: Some("Search matches either a person’s name or email address.".to_string()),
                        required: true,
                    }
                }),
            }
            h3 { "Embedded form" }
            p { "A form may keep its accessible name while the surrounding CTA owns the visible heading." }
            FormCard {
                title: "Hidden heading form".to_string(),
                action: "/design".to_string(),
                method: "get".to_string(),
                submit_label: "Send".to_string(),
                heading: crate::components::Heading::Hidden,
                fields: vec![Field::text("Example", "example", "")],
                extra_fields: Some(rsx! { Honeypot { name: "website".to_string() } }),
            }
        }
    }
}

/// The people-list question widget — bounded person-row groups.
#[component]
fn PeopleListShowcase() -> Element {
    let prior =
        r#"[{"name": "Aries Ram", "email": "aries@example.com", "title": "Managing member"}]"#;
    rsx! {
        section {
            h2 { "People list" }
            p { "A bounded set of person rows for questions like \"who are the managing members?\", pre-filled from a prior answer." }
            // `/design` is a GET-only route, so the demo submits with GET to
            // navigate back to the gallery rather than POST into a 405. The
            // production questionnaire posts these inputs with the rest of its
            // form.
            form { action: "/design", method: "get",
                PeopleListInputs { prior_json: prior.to_string(), rows: 2 }
            }
        }
    }
}

/// Navigation + link chrome: the breadcrumbs and an off-site link. Every one of
/// these takes an `href` and emits a plain anchor — the injected-link contract,
/// visible.
#[component]
fn NavigationShowcase() -> Element {
    rsx! {
        section {
            h2 { "Navigation & links" }
            p {
                "Each control below takes an "
                code { "href" }
                " and renders a plain anchor, so it works with no client bundle. A client that \
                 wants client-side navigation wraps the anchor where it mounts the component; \
                 nothing here imports a router."
            }
            BackBreadcrumb { href: "/".to_string(), label: "Back to home".to_string() }
            LawyerPortalBreadcrumb {}
            p {
                "An off-site link opens in a new tab with the OWASP "
                code { "rel" }
                " pair and an arrow: "
                ExternalLink { href: crate::source_repository::NAVIGATOR_HREF.to_string(), "Neon Law Navigator" }
                "."
            }
            p {
                "The footer's source-repository line. The count is a prop, read from \
                 a cache the server refreshes in the background at most once an hour — the component never fetches, which is why \
                 it renders here with no network at all. Both states are shown, because the \
                 second is the ordinary one before the first refresh lands:"
            }
            GitHubStars {
                href: "https://github.com/neon-law/navigator".to_string(),
                repo: "neon-law/navigator".to_string(),
                stars: 1234u64,
            }
            GitHubStars {
                href: "https://github.com/neon-law/navigator".to_string(),
                repo: "neon-law/navigator".to_string(),
            }
            p {
                "Neon Law's header and home hero lead with the repository instead of a \
                 voice line, with and without a known count:"
            }
            StarRepoButton { class: "nav-btn nav-btn--primary".to_string(), stars: 1234u64 }
            StarRepoButton { class: "nav-btn nav-btn--primary".to_string() }
        }
    }
}

/// The brand-token swatches. Each chip resolves its own `--nav-*` property, so
/// the gallery shows the running deploy's brand rather than a hard-coded ramp.
#[component]
fn PaletteSection() -> Element {
    rsx! {
        section {
            h2 { "Brand tokens" }
            p {
                "Each chip paints "
                code { "var(--nav-…)" }
                " rather than a literal colour, so this page renders whichever brand the \
                 process is running as. A component that hard-codes a value pins one of three \
                 brands into shared code."
            }
            p {
                "Neon Law uses copper as its primary. Read the semantic token instead of \
                 carrying a brand's colour into a shared component."
            }
            div { class: "design-swatches",
                for token in SWATCH_TOKENS.iter() {
                    div { class: "design-swatch",
                        span {
                            class: "design-swatch__chip",
                            style: "--design-swatch-value: var({token});",
                        }
                        code { "{token}" }
                    }
                }
            }
        }
    }
}

/// The inline-SVG icon gallery section.
#[component]
fn IconsSection() -> Element {
    rsx! {
        section {
            h2 { "Icons" }
            p { "Inline SVG — no icon font. Each inherits the surrounding text size and color." }
            div { class: "design-icons",
                for (name , label) in ICONS.iter() {
                    span { class: "design-icon",
                        span { class: "design-icon__glyph",
                            Icon { name: *name, label: label.to_string() }
                        }
                        code { "{name.glyph()}" }
                    }
                }
            }
        }
    }
}

/// The `Accordion` gallery section.
#[component]
fn AccordionSection() -> Element {
    rsx! {
        section {
            h2 { "Accordion" }
            p {
                "A native "
                code { "<details>" }
                " disclosure — no JavaScript, keyboard-accessible by default, open before hydration. On "
                code { "/notations/{{slug}}" }
                " Frontmatter and Workflow stay in these, under the question. A notation with no questionnaire discloses its Body the same way."
            }
            Accordion { title: "Frontmatter".to_string(),
                p { "Collapsed by default; expands to the template's declared YAML." }
            }
            Accordion { title: "Body".to_string(), open: true,
                p { "The " code { "open" } " prop seeds the initial disclosed state." }
            }
        }
    }
}

/// The `Tabs` gallery section.
#[component]
fn TabsSection() -> Element {
    rsx! {
        section {
            h2 { "Tabs" }
            p {
                "Link-driven tabs — each item is a plain "
                code { "href" }
                ", so the selected panel is in the HTML before hydration. The client matter page uses these for Documents and Testimonial."
            }
            Tabs {
                aria_label: "Matter sections".to_string(),
                tabs: vec![
                    Tab::new("Documents", "/design?tab=documents", true),
                    Tab::new("Testimonial", "/design?tab=testimonial", false),
                ],
            }
        }
    }
}

/// A real notation's YAML frontmatter, grounding [`CodeBlock`]'s `lang` prop
/// the same way [`SNIPPETS`] grounds its Rust source: [`yaml_snippet_is_a_real_frontmatter`]
/// fails the build if this ever drifts from the actual file.
const YAML_SNIPPET: &str =
    "kind: onboarding\ntitle: Onboarding Letter\nrespondent_type: person_and_entity";

/// The grounded component-source snippets section.
#[component]
fn SnippetsSection() -> Element {
    rsx! {
        section {
            h2 { "Component source" }
            p { "Copy-paste-ready, and grounded: a drift test fails the build if any snippet stops matching its source file." }
            for snippet in SNIPPETS.iter() {
                figure {
                    figcaption { "{snippet.caption} — "
                        code { "webapp/{snippet.source}" }
                    }
                    // Highlighted server-side by syntect (the CodeBlock component),
                    // so the coloured tokens are in the pre-hydration HTML with no
                    // client highlighter.
                    CodeBlock { code: snippet.code.to_string() }
                }
            }
            figure {
                figcaption {
                    "A notation's frontmatter — "
                    code { "CodeBlock" }
                    "'s "
                    code { "lang" }
                    " prop renders any language syntect knows, not only Rust."
                }
                CodeBlock { code: YAML_SNIPPET.to_string(), lang: "yaml".to_string() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_page, SNIPPETS};

    #[cfg(feature = "server")]
    #[test]
    fn brand_previews_use_the_registered_marks_and_palettes() {
        use super::design_brands;
        use views::brand::BrandKey;

        let brands = design_brands();
        let keys = [
            BrandKey::Vesta,
            BrandKey::Daybridge,
            BrandKey::Neon,
            BrandKey::GuiebShook,
        ];
        assert_eq!(brands.len(), keys.len());
        for (preview, key) in brands.iter().zip(keys) {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            assert_eq!(preview.name, branding.firm.site_name);
            assert_eq!(preview.logo, branding.firm.logo_href);
            assert_eq!(preview.colors[0], key.default_palette().light.primary);
            assert_eq!(preview.href, key.public_home_href());
        }
    }

    /// A stray, blank, or absent step degrades to step 1 (`None`) instead of
    /// failing the query extraction; a positive integer reads through.
    #[test]
    fn the_step_query_reads_a_number_and_forgives_anything_else() {
        let step = |raw: &str| {
            serde_json::from_value::<super::DemoQuery>(serde_json::json!({ "step": raw }))
                .expect("a stray step never fails the query")
                .step
        };
        assert_eq!(step("3"), Some(3));
        assert_eq!(step("oops"), None);
    }

    #[test]
    fn a_period_chip_swaps_the_dashboard_buckets() {
        let mut page = crate::test_events::Mounted::new(dioxus::prelude::VirtualDom::new(
            super::DashboardShowcase,
        ));
        let month = page.html();
        assert_eq!(month.matches("aria-pressed=\"true\"").count(), 1, "{month}");
        let mut seen = Vec::new();
        for chip in 0..page.count("click") {
            page.click(chip);
            seen.push(page.html());
        }
        assert!(seen.contains(&month), "one chip is the default period");
        assert!(
            seen.iter().any(|html| *html != month),
            "the other redraws the chart"
        );
    }

    #[test]
    fn parse_page_is_lenient_about_junk() {
        assert_eq!(parse_page(Some("3")), Some(3));
        assert_eq!(parse_page(Some(" 2 ")), Some(2));
        assert_eq!(parse_page(None), None);
        assert_eq!(parse_page(Some("")), None);
        assert_eq!(parse_page(Some("oops")), None);
        assert_eq!(parse_page(Some("-1")), None);
    }

    /// A multi-field `?sort=` applies every field: a later field breaks the ties
    /// the earlier ones leave, and flipping it reverses only the tied group.
    #[cfg(feature = "server")]
    #[test]
    fn sort_demo_rows_applies_a_secondary_field_as_the_tiebreaker() {
        use super::{sort_demo_rows, DemoRow};
        let row = |name: &str, role: &str| DemoRow {
            name: name.to_string(),
            role: role.to_string(),
        };
        let mut rows = vec![
            row("Scorpio", "Engineer"),
            row("Aries", "Engineer"),
            row("Libra", "Manager"),
        ];

        sort_demo_rows(&mut rows, "role,name");
        let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, vec!["Aries", "Scorpio", "Libra"]);

        sort_demo_rows(&mut rows, "role,-name");
        let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, vec!["Scorpio", "Aries", "Libra"]);
    }

    /// Each gallery snippet must be a verbatim substring of the source file it
    /// cites, so the living contract can never drift from the real components.
    #[test]
    fn snippets_are_exact_copies_of_cited_sources() {
        let crate_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for snippet in SNIPPETS {
            let path = crate_root.join(snippet.source);
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            assert!(
                source.contains(snippet.code),
                "snippet for {:?} is not a verbatim substring of {}:\n{}",
                snippet.caption,
                snippet.source,
                snippet.code,
            );
        }
    }

    /// [`super::YAML_SNIPPET`] grounds the gallery's YAML `CodeBlock` example
    /// the same way [`snippets_are_exact_copies_of_cited_sources`] grounds
    /// the Rust ones — a verbatim substring of the real template, not
    /// hand-typed illustrative YAML that can drift unnoticed.
    #[test]
    fn yaml_snippet_is_a_real_frontmatter() {
        let crate_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = crate_root.join("../templates/notations/neon_law/onboarding__letter.md");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let (file, snippet) = (path.display(), super::YAML_SNIPPET);
        assert!(
            source.contains(snippet),
            "the gallery's YAML snippet is not a verbatim substring of {file}:\n{snippet}"
        );
    }

    #[test]
    fn pricing_showcase_books_consultations_without_email_drafts() {
        use super::PricingShowcase;
        use dioxus::prelude::*;

        fn app() -> Element {
            rsx! { PricingShowcase {} }
        }

        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert_eq!(html.matches("href=\"/consultation\"").count(), 2);
        assert_eq!(html.matches("Book Consultation").count(), 2);
        assert!(!html.contains("mailto:"), "{html}");
    }

    /// Every period carries two live series — the line chart has something to
    /// draw behind either chip, with no non-finite point reaching the SVG.
    #[test]
    fn dashboard_fixture_periods_carry_two_live_series() {
        use super::{intake_series, DashboardPeriod};

        for period in [DashboardPeriod::Day, DashboardPeriod::Month] {
            let series = intake_series(period.intake_rows());
            assert_eq!(series.len(), 2, "{period:?}");
            for s in &series {
                assert!(s.points.len() >= 2, "{period:?}: {}", s.name);
                assert!(
                    s.points
                        .iter()
                        .all(|p| p.value.is_finite() && p.value >= 0.0),
                    "{period:?}: {} has a non-finite or negative point",
                    s.name
                );
            }
        }
    }

    /// The showcase renders server-side with no hydration: the month chip is
    /// the pressed one, the month buckets are drawn, and no chart fell into
    /// its empty state.
    #[test]
    fn dashboard_showcase_renders_server_side_with_the_month_default() {
        use super::DashboardShowcase;
        use dioxus::prelude::*;

        fn app() -> Element {
            rsx! { DashboardShowcase {} }
        }

        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        // The Month chip pressed, the Day chip not.
        assert!(html.contains("aria-pressed=\"true\"",), "{html}");
        assert!(html.contains("aria-pressed=\"false\"",), "{html}");
        // Month buckets on the line's x axis (no daily bucket appears).
        assert!(html.contains("2025-11"), "{html}");
        assert!(!html.contains("2026-10-17"), "{html}");
        // Both panels of the two-thirds/one-third row drew their drawings.
        assert!(html.contains("Matters by practice"), "{html}");
        assert!(html.contains("Signed retainers"), "{html}");
        assert!(html.contains("New intake by source"), "{html}");
        // Every stat card carried its sparkline, and none fell to the empty state.
        assert_eq!(html.matches("nav-chart__stat-value").count(), 4, "{html}");
        assert!(!html.contains("nav-chart__empty"), "{html}");
        // The donut's rows reappear in the table beneath.
        assert!(html.contains("Estate planning"), "{html}");
    }

    #[cfg(feature = "server")]
    #[test]
    fn an_unadvertised_sort_key_leaves_the_order_to_the_next_field() {
        use super::{sort_demo_rows, DemoRow};
        let row = |name: &str| DemoRow {
            name: name.to_string(),
            role: "Lawyer".to_string(),
        };
        let mut rows = [row("Alpha"), row("Beta")];
        sort_demo_rows(&mut rows, "unknown,role,-name");
        assert_eq!(
            [rows[0].name.as_str(), rows[1].name.as_str()],
            ["Beta", "Alpha"]
        );
    }
}
