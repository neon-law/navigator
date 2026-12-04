//! Firm content catalog for Brand-scoped Blog Posts.
//!
//! The catalog, dashboard, and calendar read the `post` and
//! `social_publication` tables. The native form schedules approved Posts through
//! the same command as the CLI. These pages show the
//! declared video and orientation, the measured orientation, and why each
//! provider would refuse the Post. The schedule on each page is read
//! from those tables alone, so it does not depend on which durable workflow
//! engine sends the Posts. A cancellation holds a future schedule.

use chrono::Utc;
#[cfg(any(feature = "server", test))]
use chrono::{Datelike, NaiveDate};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Choice, Field, FormCard, Heading};
use crate::people::ViewerRole;

pub const APP_PATH: &str = "/app/admin/blog";

/// The social publishing calendar, where scheduled Posts can be cancelled.
const SOCIAL_CALENDAR_PATH: &str = "/app/social/calendar";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlogPostRow {
    pub id: String,
    pub brand: String,
    pub slug: String,
    pub title: String,
    pub status: String,
    pub publish_at: String,
    pub video_asset: Option<String>,
    #[serde(default)]
    pub video_url: Option<String>,
    #[serde(default)]
    pub vertical_video: bool,
    #[serde(default)]
    pub tiktok_ai_generated: Option<bool>,
    #[serde(default)]
    pub video_orientation: Option<String>,
    #[serde(default)]
    pub eligibility: Vec<ProviderEligibility>,
    pub facebook_caption: Option<String>,
    pub instagram_caption: Option<String>,
    pub threads_caption: Option<String>,
    pub youtube_caption: Option<String>,
    pub tiktok_caption: Option<String>,
    pub linkedin_caption: Option<String>,
    pub x_caption: Option<String>,
    pub selected_social_accounts: Vec<String>,
    /// The Post's provider links. `link` is `None` until the provider post is
    /// known.
    #[serde(default)]
    pub social_links: Vec<SocialLinkRow>,
}

impl BlogPostRow {
    fn captions(&self) -> [(&'static str, &Option<String>); 7] {
        [
            ("Facebook", &self.facebook_caption),
            ("Instagram", &self.instagram_caption),
            ("Threads", &self.threads_caption),
            ("YouTube", &self.youtube_caption),
            ("TikTok", &self.tiktok_caption),
            ("LinkedIn", &self.linkedin_caption),
            ("X", &self.x_caption),
        ]
    }
}

/// One provider link a Post carries.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialLinkRow {
    pub provider: String,
    pub handle: String,
    pub link: Option<String>,
}

fn disclosure_label(disclosure: Option<bool>) -> &'static str {
    match disclosure {
        Some(true) => "AI generated",
        Some(false) => "Not AI generated",
        None => "Not declared; publishing blocked",
    }
}

/// Whether one provider could receive a Post, and why not.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderEligibility {
    pub provider: String,
    pub refusal: Option<String>,
}

/// The providers whose eligibility the catalog explains.
#[cfg(feature = "server")]
const ELIGIBILITY_PROVIDERS: &[(&str, &str)] = &[
    ("facebook", "Facebook"),
    ("instagram", "Instagram"),
    ("threads", "Threads"),
    ("youtube", "YouTube"),
    ("linkedin", "LinkedIn"),
    ("x", "X"),
    ("tiktok", "TikTok for Business"),
];

/// A video upload's measured shape and the frontmatter lines that use it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedVideo {
    pub key: String,
    pub width: u32,
    pub height: u32,
    pub orientation: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialAccountChoice {
    pub id: String,
    #[serde(default)]
    pub provider_account_id: String,
    pub brand: String,
    pub provider: String,
    pub display_name: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialPublicationRow {
    pub post_id: String,
    pub provider: String,
    pub state: String,
    pub provider_post_id: Option<String>,
    pub permalink: Option<String>,
    pub last_error: Option<String>,
    /// When the publication last changed, RFC 3339 in UTC.
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct BlogCatalogPage {
    pub role: ViewerRole,
    pub brands: Vec<String>,
    pub rows: Vec<BlogPostRow>,
    pub social_accounts: Vec<SocialAccountChoice>,
    pub publications: Vec<SocialPublicationRow>,
    pub csrf_token: String,
    pub error: Option<String>,
    pub uploaded_video: Option<UploadedVideo>,
    pub brand_filter: Option<String>,
    pub tokens_href: String,
    pub firm_name: String,
    #[serde(default)]
    pub calendar: CalendarMonth,
    /// A saved Brand default can yield no valid instant on the selected date.
    #[serde(default)]
    publication_suggestions: std::collections::BTreeMap<String, Option<String>>,
    /// The redesigned shell's person menu, firm switcher and sidebar counts.
    #[serde(default)]
    pub(crate) shell: crate::inbox::InboxShell,
    #[serde(default)]
    pub(crate) logo: Option<crate::components::AppLogo>,
}

/// A UTC calendar month carried with the authorized catalog response.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CalendarMonth {
    label: String,
    month: String,
    previous: String,
    next: String,
    today: String,
    days: Vec<Option<String>>,
    compose_at: String,
    #[serde(default)]
    selected_day: Option<chrono::NaiveDate>,
}

#[cfg(any(feature = "server", test))]
fn calendar_month(month: Option<&str>, day: Option<&str>, today: NaiveDate) -> CalendarMonth {
    let first = month
        .and_then(|value| {
            NaiveDate::parse_from_str(&format!("{value}-01"), "%Y-%m-%d")
                .ok()
                .filter(|date| date.format("%Y-%m").to_string() == value)
        })
        .filter(|date| (1900..=9998).contains(&date.year()))
        .unwrap_or(today.with_day(1).unwrap_or(today));
    let previous = first
        .checked_sub_months(chrono::Months::new(1))
        .unwrap_or(first);
    let next = first
        .checked_add_months(chrono::Months::new(1))
        .unwrap_or(first);
    let mut days = vec![None; first.weekday().num_days_from_sunday() as usize];
    let mut date = first;
    while date < next {
        days.push(Some(date.to_string()));
        let Some(next_day) = date.succ_opt() else {
            break;
        };
        date = next_day;
    }
    while !days.len().is_multiple_of(7) {
        days.push(None);
    }
    let selected_day = day
        .and_then(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .filter(|date| *date >= first && *date < next);
    let compose_at = selected_day.map_or_else(String::new, |date| format!("{date}T09:00:00+00:00"));
    CalendarMonth {
        label: first.format("%B %Y").to_string(),
        month: first.format("%Y-%m").to_string(),
        previous: previous.format("%Y-%m").to_string(),
        next: next.format("%Y-%m").to_string(),
        today: today.to_string(),
        days,
        compose_at,
        selected_day,
    }
}

/// A month or day link that stays on the page at `base`.
fn calendar_href(page: &BlogCatalogPage, base: &str, month: &str, day: Option<&str>) -> String {
    let mut url = format!("{base}?month={month}");
    if let Some(brand) = page.brand_filter.as_ref() {
        let encoded =
            percent_encoding::utf8_percent_encode(brand, percent_encoding::NON_ALPHANUMERIC);
        url = format!("{url}&brand_key={encoded}");
    }
    if let Some(day) = day {
        url = format!("{url}&day={day}#compose-post");
    }
    url
}

fn post_utc_date(row: &BlogPostRow) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(&row.publish_at)
        .ok()
        .map(|date| date.with_timezone(&Utc).format("%Y-%m-%d").to_string())
}

fn post_utc_time(row: &BlogPostRow) -> String {
    chrono::DateTime::parse_from_rfc3339(&row.publish_at)
        .map(|date| date.with_timezone(&Utc).format("%H:%M UTC").to_string())
        .unwrap_or_default()
}

fn post_providers(page: &BlogCatalogPage, row: &BlogPostRow) -> String {
    let providers = page
        .social_accounts
        .iter()
        .filter(|account| row.selected_social_accounts.contains(&account.id))
        .map(|account| account.provider.as_str())
        .chain(row.social_links.iter().map(|link| link.provider.as_str()))
        .chain(
            page.publications
                .iter()
                .filter(|item| item.post_id == row.id)
                .map(|item| item.provider.as_str()),
        )
        .collect::<std::collections::BTreeSet<_>>();
    if providers.is_empty() {
        return "Website only".into();
    }
    providers
        .into_iter()
        .map(provider_label)
        .collect::<Vec<_>>()
        .join(" · ")
}

#[server]
#[allow(clippy::too_many_lines)]
pub async fn blog_catalog_page() -> Result<BlogCatalogPage, ServerFnError> {
    let role = crate::admin_listing::require_admin().await?;
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let person = crate::admin_listing::injected_person_id()
        .await
        .ok_or_else(|| ServerFnError::new("admin access required"))?;
    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        _ => return Err(ServerFnError::new("admin access required")),
    };
    let brands = store::posts::manageable_brand_keys(&application_store, store_role, person)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let posts = store::posts::for_actor(&application_store, store_role, person)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let query =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<ErrorQuery>, _>()
            .await
            .ok()
            .map(|axum::extract::Query(query)| query)
            .unwrap_or_default();
    let brand_filter = query.brand_key.filter(|brand| brands.contains(brand));
    let uploaded_video = match query.video_asset.as_deref() {
        Some(key) => store::posts::find_video(&application_store, key)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?
            .filter(|video| brands.contains(&video.brand_key))
            .map(|video| UploadedVideo {
                key: video.object_key,
                width: video.width,
                height: video.height,
                orientation: video.orientation,
            }),
        None => None,
    };
    let posts = posts
        .into_iter()
        .filter(|post| {
            brand_filter
                .as_ref()
                .is_none_or(|brand| brand == &post.brand_key)
        })
        .collect::<Vec<_>>();
    let social_accounts = store::social_accounts::for_actor(&application_store, store_role, person)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?
        .into_iter()
        .filter(|account| account.status == "connected")
        .map(|account| SocialAccountChoice {
            id: account.id,
            provider_account_id: account.provider_account_id,
            brand: account.brand_key,
            provider: account.provider.as_str().to_string(),
            display_name: account.display_name,
        })
        .collect();
    let publication_rows = store::social_publications::for_posts(
        &application_store,
        &posts.iter().map(|post| post.id).collect::<Vec<_>>(),
    )
    .await
    .map_err(|error| ServerFnError::new(error.to_string()))?;
    let publications = publication_rows
        .into_iter()
        .map(|publication| SocialPublicationRow {
            post_id: publication.post_id.to_string(),
            provider: publication.provider,
            state: publication.state,
            provider_post_id: publication.provider_post_id,
            permalink: publication.permalink,
            last_error: publication.last_error,
            updated_at: publication.updated_at.to_rfc3339(),
        })
        .collect();
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();
    let now = Utc::now();
    let calendar = calendar_month(
        query.month.as_deref(),
        query.day.as_deref(),
        now.date_naive(),
    );
    let publication_suggestions = store::brands::publication_defaults(&application_store, &brands)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?
        .into_iter()
        .map(|(brand, settings)| {
            (
                brand,
                settings
                    .suggest(calendar.selected_day, now)
                    .map(|at| at.to_rfc3339()),
            )
        })
        .collect();
    Ok(BlogCatalogPage {
        role,
        brands,
        rows: posts
            .into_iter()
            .map(|post| BlogPostRow {
                id: post.id.to_string(),
                brand: post.brand_key,
                slug: post.slug,
                title: post.title,
                status: post.status,
                publish_at: post
                    .publish_at
                    .map_or_else(|| "Immediately".into(), |at| at.to_rfc3339()),
                video_url: post
                    .video_asset
                    .as_deref()
                    .map(views::assets::bucket_asset_url),
                eligibility: ELIGIBILITY_PROVIDERS
                    .iter()
                    .map(|(provider, label)| ProviderEligibility {
                        provider: (*label).to_string(),
                        refusal: store::posts::provider_eligibility(
                            provider,
                            post.video_asset.as_deref(),
                            post.vertical_video,
                            post.video_orientation.as_deref(),
                        )
                        .err()
                        .map(str::to_string),
                    })
                    .collect(),
                vertical_video: post.vertical_video,
                tiktok_ai_generated: post.tiktok_ai_generated,
                video_orientation: post.video_orientation,
                video_asset: post.video_asset,
                facebook_caption: post.facebook_caption,
                instagram_caption: post.instagram_caption,
                threads_caption: post.threads_caption,
                youtube_caption: post.youtube_caption,
                tiktok_caption: post.tiktok_caption,
                linkedin_caption: post.linkedin_caption,
                x_caption: post.x_caption,
                selected_social_accounts: post.selected_social_accounts,
                social_links: post
                    .social_links
                    .into_iter()
                    .map(|link| SocialLinkRow {
                        provider: link.provider,
                        handle: link.account,
                        link: link.permalink,
                    })
                    .collect(),
            })
            .collect(),
        social_accounts,
        publications,
        csrf_token,
        error: query.error,
        uploaded_video,
        brand_filter,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        calendar,
        publication_suggestions,
        // The shell's person and counts read the application database, which this route reaches only through the
        // request's own store.
        shell: crate::server_store::with_request_store(async {
            Ok(crate::inbox::inbox_shell(role).await)
        })
        .await
        .unwrap_or_default(),
        logo: crate::app_chrome::app_logo_from_context().await,
    })
}

/// One line of the publishing schedule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleEntry {
    /// RFC 3339 in UTC, so entries sort by their text.
    pub when: String,
    pub brand: String,
    pub title: String,
    /// What is happening or happened: `Scheduled`, `Published on the site`,
    /// `Sent to Facebook`, and so on.
    pub what: String,
    pub link: Option<String>,
}

fn provider_label(provider: &str) -> String {
    ELIGIBILITY_LABELS
        .iter()
        .find(|(name, _)| *name == provider)
        .map_or_else(|| provider.to_string(), |(_, label)| (*label).to_string())
}

const ELIGIBILITY_LABELS: &[(&str, &str)] = &[
    ("facebook", "Facebook"),
    ("instagram", "Instagram"),
    ("threads", "Threads"),
    ("youtube", "YouTube"),
    ("linkedin", "LinkedIn"),
    ("x", "X"),
    ("tiktok", "TikTok for Business"),
];

/// Group website and provider outcomes for the publishing schedule.
fn schedule_entries(
    page: &BlogCatalogPage,
) -> (Vec<ScheduleEntry>, Vec<ScheduleEntry>, Vec<ScheduleEntry>) {
    let mut upcoming = Vec::new();
    let mut sent = Vec::new();
    let mut attention = Vec::new();
    for row in &page.rows {
        let entry = |when: &str, what: String, link: Option<String>| ScheduleEntry {
            when: when.to_string(),
            brand: row.brand.clone(),
            title: row.title.clone(),
            what,
            link,
        };
        match row.status.as_str() {
            "scheduled" => upcoming.push(entry(&row.publish_at, "Scheduled".into(), None)),
            "published" => sent.push(entry(&row.publish_at, "Published on the site".into(), None)),
            _ => {}
        }
        for publication in page
            .publications
            .iter()
            .filter(|item| item.post_id == row.id)
        {
            let provider = provider_label(&publication.provider);
            let (bucket, what, link) = match publication.state.as_str() {
                "confirmed" => {
                    let what = if publication.permalink.is_some() {
                        format!("Sent to {provider}")
                    } else {
                        format!("Sent to {provider} · Link pending")
                    };
                    (&mut sent, what, publication.permalink.clone())
                }
                "sending" => (&mut upcoming, format!("Sending to {provider}"), None),
                "failed" => (
                    &mut attention,
                    format!("Could not send to {provider}"),
                    None,
                ),
                "unknown" => (
                    &mut attention,
                    format!("{provider}: outcome unknown, needs reconciliation"),
                    None,
                ),
                other => (&mut attention, format!("{provider}: {other}"), None),
            };
            bucket.push(entry(&publication.updated_at, what, link));
        }
    }
    upcoming.sort_by(|a, b| a.when.cmp(&b.when).then_with(|| a.title.cmp(&b.title)));
    sent.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.title.cmp(&b.title)));
    attention.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| a.title.cmp(&b.title)));
    (upcoming, sent, attention)
}

fn schedule_table(
    label: &'static str,
    entries: Vec<ScheduleEntry>,
    empty: &'static str,
) -> Element {
    rsx! {
        div { class: "card table-wrap",
            div { class: "card-head", h2 { "{label}" } span { class: "sub", "{entries.len()}" } }
            if entries.is_empty() {
                div { class: "empty", "{empty}" }
            } else {
                table { class: "table schedule-table",
                    thead { tr { th { scope: "col", "When" } th { scope: "col", class: "hide-sm", "Brand" }
                        th { scope: "col", "Post" } th { scope: "col", "What" } } }
                    tbody {
                        for (index, entry) in entries.into_iter().enumerate() {
                            tr { key: "{index}", style: "cursor:default",
                                td { style: "white-space:nowrap", time { datetime: "{entry.when}", "{when_label(&entry.when)}" } }
                                td { class: "hide-sm", span { class: "tag grey", "{entry.brand}" } }
                                td { b { style: "font-weight:500", "{entry.title}" } }
                                td { class: "small", "{entry.what}"
                                    if let Some(link) = entry.link.as_ref() { " · " a { class: "link", href: "{link}", "Open post" } }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A UTC instant as the schedule shows it: "Oct 23, 2026 · 07:00".
fn when_label(when: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(when).map_or_else(
        |_| when.to_string(),
        |at| {
            at.with_timezone(&Utc)
                .format("%b %-d, %Y · %H:%M")
                .to_string()
        },
    )
}

/// The publishing schedule shown at the top of the social pages. Sending itself is a durable workflow; this only
/// reads the outcome tables.
fn schedule_section(page: &BlogCatalogPage) -> Element {
    rsx! {
        section { id: "publishing-schedule", class: "ct-section", "aria-labelledby": "publishing-schedule-heading",
            div { class: "ct-section__head", h2 { id: "publishing-schedule-heading", "Publishing schedule" } span { class: "small muted", "Times are UTC." } }
            {schedule_tables(page)}
        }
    }
}

fn schedule_tables(page: &BlogCatalogPage) -> Element {
    let (upcoming, sent, attention) = schedule_entries(page);
    rsx! {
        div { class: "stack",
            {schedule_table("Going out", upcoming, "Nothing is scheduled.")}
            {schedule_table("Needs attention", attention, "No deliveries need attention.")}
            {schedule_table("Went out", sent, "Nothing has gone out yet.")}
        }
    }
}

/// A Post's provider links, with the handle each one names.
fn social_links_list(row: &BlogPostRow) -> Element {
    rsx! {
        if !row.social_links.is_empty() {
            ul { class: "ct-list small", "aria-label": "Social links",
                for link in row.social_links.iter() {
                    li {
                        "{provider_label(&link.provider)} (@{link.handle}): "
                        if let Some(href) = link.link.as_ref() {
                            a { class: "link", href: "{href}", "Open post" }
                        } else {
                            span { class: "muted", "link pending" }
                        }
                    }
                }
            }
        }
    }
}

/// The Post's video, its declared and measured orientation, and each
/// provider's eligibility. Eligibility explains; it never selects an account.
fn media_and_eligibility(row: &BlogPostRow) -> Element {
    let declared = if row.vertical_video {
        "vertical"
    } else {
        "not vertical"
    };
    let measured = row
        .video_orientation
        .as_deref()
        .unwrap_or("not measured here");
    rsx! {
        div { class: "ct-media",
            if let Some(video) = row.video_url.as_ref() {
                video { class: "ct-video", controls: true, preload: "metadata", src: "{video}" }
                p { class: "small muted", "Video: declared {declared}; measured {measured}." }
            } else {
                p { class: "small muted", "Text-only Post." }
            }
            ul { class: "ct-elig", "aria-label": "Provider eligibility",
                for item in row.eligibility.iter() {
                    li { class: if item.refusal.is_some() { "tag grey" } else { "tag green" },
                        title: "{item.refusal.clone().unwrap_or_default()}",
                        if let Some(refusal) = item.refusal.as_ref() {
                            "{item.provider}: not eligible, because {refusal}."
                        } else {
                            "{item.provider}: eligible when selected."
                        }
                    }
                }
            }
        }
    }
}

/// The social publishing dashboard.
const SOCIAL_PATH: &str = "/app/social";

/// Content's three pages, as the sidebar lists them under Content.
fn content_subnav(current: &str) -> Vec<(String, String, bool)> {
    [
        ("Posts", APP_PATH),
        ("Calendar", SOCIAL_CALENDAR_PATH),
        ("Publishing", SOCIAL_PATH),
    ]
    .into_iter()
    .map(|(label, href)| (label.to_string(), href.to_string(), label == current))
    .collect()
}

/// The redesigned shell around a Content page.
fn content_shell(page: &BlogCatalogPage, current: &str, title: &str, body: Element) -> Element {
    rsx! {
        document::Title { "{title} · Navigator" }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, None, true),
            active: "Content",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: None, path: APP_PATH.into() },
            alerts: page.shell.counts.overdue(),
            subnav: content_subnav(current),
            {body}
        }
    }
}

#[component]
pub fn SocialDashboard() -> Element {
    let resource = use_server_future(blog_catalog_page)?;
    let Some(Ok(page)) = &*resource.read() else {
        return rsx! { main { id: "social-dashboard", p { "Loading social publishing…" } } };
    };
    social_dashboard_body(page)
}

fn social_dashboard_body(page: &BlogCatalogPage) -> Element {
    let rows = page.rows.iter().map(|row| {
        rsx! {
            details { class: "card ct-card", key: "{row.id}",
                summary { class: "card-head",
                    div { class: "ct-card__title", h2 { "{row.title}" }
                        span { class: "sub", "{row.brand} · {post_day(row)} · {post_providers(page, row)}" } }
                    span { class: status_tag(&row.status), "{status_label(&row.status)}" }
                }
                div { class: "card-body ct-card__body",
                    {media_and_eligibility(row)}
                    {social_links_list(row)}
                    if row.selected_social_accounts.is_empty() {
                        p { class: "small", "No social accounts selected." }
                    } else {
                        p { class: "small", "Selected channels: {row.selected_social_accounts.len()}" }
                    }
                    dl { class: "facts",
                        for (label, caption) in row.captions() {
                            dt { "{label}" } dd { "{caption.as_deref().unwrap_or(\"No caption\")}" }
                        }
                        dt { "TikTok AI disclosure" } dd { "{disclosure_label(row.tiktok_ai_generated)}" }
                    }
                    for publication in page.publications.iter().filter(|item| item.post_id == row.id) {
                        p { class: "small",
                            span { class: publication_tag(&publication.state), "{publication.provider}: {publication.state}" } " "
                            if let Some(link) = publication.permalink.as_ref() { a { class: "link", href: "{link}", "Open post" } }
                            if let Some(provider_id) = publication.provider_post_id.as_ref() { " · Provider ID: {provider_id}" }
                            if let Some(_error) = publication.last_error.as_ref() {
                                " · Details are available to an authorized administrator."
                            }
                        }
                    }
                }
            }
        }
    });
    content_shell(
        page,
        "Publishing",
        "Social publishing",
        rsx! {
            div { id: "social-dashboard",
                div { class: "page-head",
                    div { h1 { "Social publishing" } p { "Each Post’s channels, captions and whether it went out." } }
                    div { class: "actions", a { class: "btn", href: SOCIAL_CALENDAR_PATH, "Open calendar" } }
                }
                {schedule_section(page)}
                crate::lead_sources::LeadSourcesSection {}
                section { class: "ct-section",
                    div { class: "ct-section__head", h2 { "Posts" } span { class: "small muted", "Open one for its channels, captions and delivery." } }
                    div { class: "team-home__cards stack", "aria-label": "Brand publications", {rows} }
                }
            }
        },
    )
}

#[component]
pub fn SocialCalendar() -> Element {
    let resource = use_server_future(blog_catalog_page)?;
    let Some(Ok(page)) = &*resource.read() else {
        return rsx! { main { id: "social-calendar", p { "Loading publishing calendar…" } } };
    };
    social_calendar_body(page)
}

fn social_calendar_body(page: &BlogCatalogPage) -> Element {
    let rows = page
        .rows
        .iter()
        .filter(|row| row.status == "scheduled")
        .map(|row| {
            let cancel_action = format!("/app/social/calendar/{}/cancel", row.id);
            let cancel_token = page.csrf_token.clone();
            let title = row.title.clone();
            let brand = row.brand.clone();
            let publish_at = row.publish_at.clone();
            rsx! {
                div { id: "scheduled-post-{row.id}", class: "card ct-card", key: "{row.id}",
                    div { class: "card-head",
                        div { class: "ct-card__title", h2 { "{title}" } span { class: "sub", "{brand} · Scheduled: {publish_at}" } }
                        form { method: "post", action: "{cancel_action}", "aria-label": "Cancel {title} schedule",
                            input { r#type: "hidden", name: "_csrf", value: "{cancel_token}" }
                            button { class: "btn sm", r#type: "submit", "Cancel schedule" }
                        }
                    }
                    div { class: "card-body ct-card__body", {media_and_eligibility(row)} }
                }
            }
        });
    content_shell(
        page,
        "Calendar",
        "Publishing calendar",
        rsx! {
            div { id: "social-calendar",
                div { class: "page-head",
                    div { h1 { "Publishing calendar" }
                        p { "When Brand content goes out and when it went out. Cancel holds a scheduled Post before it is sent." } }
                    div { class: "actions", a { class: "btn primary", href: "{new_post_href(page, SOCIAL_CALENDAR_PATH)}", {crate::redesign::ic("plus")} "New post" } }
                }
                {brand_switch(page, SOCIAL_CALENDAR_PATH)}
                if let Some(error) = page.error.as_ref() { div { class: "callout warn", role: "alert", style: "margin-bottom:12px", "{error}" } }
                {month_grid(page, SOCIAL_CALENDAR_PATH)}
                {schedule_section(page)}
                section { class: "ct-section",
                    div { class: "ct-section__head", h2 { "Scheduled" } span { class: "small muted", "Cancel holds a Post before it is sent." } }
                    div { class: "team-home__cards stack", "aria-label": "Scheduled publications", {rows} }
                }
                details { class: "card ct-more", open: !page.calendar.compose_at.is_empty(),
                    summary { class: "card-head", h2 { "Schedule a Post" } span { class: "sub", "Approve the copy and choose its channels" } }
                    div { class: "card-body", {schedule_post_form(page)} }
                }
            }
        },
    )
}

/// The prototype's channel switch, here by Brand: All, then each Brand the viewer manages.
fn brand_switch(page: &BlogCatalogPage, base: &str) -> Element {
    let all = format!("{base}?month={}", page.calendar.month);
    let brands: Vec<(String, String)> = page
        .brands
        .iter()
        .map(|brand| {
            let encoded =
                percent_encoding::utf8_percent_encode(brand, percent_encoding::NON_ALPHANUMERIC);
            (brand.clone(), format!("{all}&brand_key={encoded}"))
        })
        .collect();
    rsx! {
        div { class: "filters", "aria-label": "Filter by Brand",
            div { class: "seg",
                a { class: if page.brand_filter.is_none() { "on" } else { "" }, href: "{all}", "All Brands" }
                for (brand, href) in brands {
                    a { class: if page.brand_filter.as_deref() == Some(brand.as_str()) { "on" } else { "" }, href: "{href}", "{brand}" }
                }
            }
            span { class: "grow" }
            span { class: "small muted", {crate::redesign::ic("sync")} " The social-publish reconciler checks every 15 minutes that scheduled posts went out." }
        }
    }
}

/// Render retained schedule copy with the same controls as the composer.
#[cfg(feature = "server")]
pub fn schedule_refusal_html(
    brand: &str,
    csrf_token: &str,
    message: &str,
    fields: Vec<Field>,
) -> String {
    let content = dioxus_ssr::render_element(rsx! {
        main { class: "nav-theme",
            h1 { "Review Post schedule" }
            p { role: "alert", "{message}" }
            p { a { href: "/app/social/calendar", "Review calendar" } }
            p { a { href: "/app/admin/brands/{brand}/edit", target: "_blank", rel: "noopener", "Connect or review social accounts in a new tab" } }
            FormCard {
                title: "Review Post schedule".to_string(),
                action: "/app/api/blog/schedule".to_string(),
                submit_label: "Approve and schedule".to_string(),
                heading: Heading::H2,
                csrf_token: Some(csrf_token.to_string()),
                fields,
            }
        }
    });
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Review Post schedule</title><link rel=\"stylesheet\" href=\"{}\"></head><body>{content}</body></html>",
        crate::components::THEME_STYLESHEET_HREF
    )
}

fn schedule_post_form(page: &BlogCatalogPage) -> Element {
    let brands = page.brands.iter().filter(|brand| {
        page.brand_filter
            .as_ref()
            .is_none_or(|selected| selected == *brand)
    });
    rsx! {
        section { id: "compose-post", aria_label: "Schedule a Post",
            h2 { "Schedule a Post" }
            p { "Choose connected destinations and approve the copy before scheduling. A blank time queues publication now. Times must include the UTC offset." }
            p { a { href: "/app/inbox", "Answer comments and questions in the inbox" }
                ". Facebook and Instagram comments and messages require configured provider permissions and verified webhook subscriptions. TikTok public comment replies require comment permissions and a verified webhook subscription." }
            for brand in brands {
                p { a { href: "/app/admin/brands/{brand}/edit", "Connect or review {brand} social accounts" } }
                {
                    let suggestion = page.publication_suggestions.get(brand);
                    let publish_at = suggestion.map_or(page.calendar.compose_at.as_str(), |time| time.as_deref().unwrap_or_default());
                    let time_help = if suggestion.is_some_and(Option::is_none) {
                        "No future default time on this date. Enter a time with its UTC offset."
                    } else {
                        "Review the suggested time and UTC offset. Leave blank to publish now."
                    };
                    let mut fields = vec![
                        Field::select("Brand", "brand", vec![Choice::new(brand, brand)], Some(brand.clone())).required(),
                        Field::text("Slug", "slug", "").required(),
                        Field::text("Title", "title", "").required(),
                        Field::text("Website description", "description", "").help("Maximum 200 characters. Used as the social caption when no provider caption is supplied.").required(),
                        Field::textarea("Facebook caption", "facebook_caption", "", 4),
                        Field::textarea("Instagram caption", "instagram_caption", "", 4),
                        Field::textarea("Threads caption", "threads_caption", "", 4),
                        Field::textarea("YouTube caption", "youtube_caption", "", 4),
                        Field::textarea("TikTok caption", "tiktok_caption", "", 4),
                        Field::textarea("LinkedIn caption", "linkedin_caption", "", 4),
                        Field::textarea("X caption", "x_caption", "", 4),
                        Field::textarea("Website Post", "body_markdown", "", 5).required(),
                        Field::text("Publication time (with UTC offset)", "publish_at", publish_at).help(time_help),
                        Field::text("Uploaded video asset", "video_asset", page.uploaded_video.as_ref().filter(|video| video.key.starts_with(&format!("img/{brand}/"))).map_or("", |video| video.key.as_str())),
                        Field::select("AI-generated video", "tiktok_ai_generated", vec![Choice::new("", "Choose for TikTok"), Choice::new("false", "No"), Choice::new("true", "Yes")], None),
                    ];
                    for provider in ["facebook", "instagram", "threads", "youtube", "tiktok", "linkedin", "x"] {
                        let mut choices = vec![Choice::new("", "Do not publish here")];
                        choices.extend(page.social_accounts.iter().filter(|account| account.brand == *brand && account.provider == provider).map(|account| Choice::new(&account.provider_account_id, account.display_name.as_deref().unwrap_or(&account.provider_account_id))));
                        if choices.len() > 1 {
                            fields.push(Field::select(format!("{provider} destination"), provider, choices, None));
                        }
                    }
                    rsx! { FormCard {
                        title: format!("Schedule for {brand}"),
                        action: "/app/api/blog/schedule".to_string(),
                        submit_label: "Approve and schedule".to_string(),
                        heading: Heading::H2,
                        csrf_token: Some(page.csrf_token.clone()),
                        fields: fields.into_iter().enumerate().map(|(index, field)| field.id(format!("schedule-{brand}-{index}"))).collect::<Vec<_>>(),
                    } }
                }
            }
        }
    }
}

#[derive(Deserialize, Default)]
pub struct ErrorQuery {
    pub error: Option<String>,
    pub video_asset: Option<String>,
    pub brand_key: Option<String>,
    pub month: Option<String>,
    pub day: Option<String>,
}

#[component]
pub fn BrandBlogCatalog() -> Element {
    let resource = use_server_future(blog_catalog_page)?;
    let Some(Ok(page)) = &*resource.read() else {
        return rsx! { main { id: "brand-blog-catalog", p { "Loading content catalog…" } } };
    };
    brand_blog_catalog_body(page)
}

fn brand_blog_catalog_body(page: &BlogCatalogPage) -> Element {
    let mut posts: Vec<&BlogPostRow> = page
        .rows
        .iter()
        .filter(|row| {
            page.brand_filter
                .as_ref()
                .is_none_or(|brand| *brand == row.brand)
        })
        .collect();
    posts.sort_by(|a, b| b.publish_at.cmp(&a.publish_at));
    let new_post = new_post_href(page, APP_PATH);
    content_shell(
        page,
        "Posts",
        "Content",
        rsx! {
            div { id: "brand-blog-catalog",
                div { class: "page-head",
                    div {
                        h1 { "Content" }
                        p { "Blog and social posts for the firm’s Brands, with their publishing calendar. Admins and Owners only; this calendar is separate from matter calendars." }
                    }
                    div { class: "actions", a { class: "btn primary", href: "{new_post}", {crate::redesign::ic("plus")} "New post" } }
                }
                {brand_switch(page, APP_PATH)}
                if let Some(error) = page.error.as_ref() { div { class: "callout warn", role: "alert", style: "margin-bottom:12px", "{error}" } }
                div { class: "two",
                    {month_grid(page, APP_PATH)}
                    div { class: "card",
                        div { class: "card-head", h2 { "Posts" } span { class: "sub", "{posts.len()}" } }
                        if posts.is_empty() { div { class: "empty", "No posts yet." } }
                        for row in posts {
                            details { class: "ct-post", key: "{row.brand}-{row.slug}",
                                summary { class: "item", style: "grid-template-columns:minmax(0,1fr) auto",
                                    div { class: "what", b { "{row.title}" } span { "{row.brand} · {post_day(row)} · {post_providers(page, row)}" } }
                                    div { class: "end", span { class: status_tag(&row.status), "{status_label(&row.status)}" } }
                                }
                                div { class: "ct-post__body",
                                    p { class: "small muted", "Slug: {row.slug}. Publish: {row.publish_at}." }
                                    {media_and_eligibility(row)}
                                    {social_links_list(row)}
                                    for (label, caption) in row.captions() {
                                        if let Some(caption) = caption { p { class: "small", b { "{label}: " } "{caption}" } }
                                    }
                                    p { class: "small", "TikTok AI disclosure: {disclosure_label(row.tiktok_ai_generated)}" }
                                    for publication in page.publications.iter().filter(|item| item.post_id == row.id) {
                                        p { class: "small", "{provider_label(&publication.provider)}: {publication.state}. "
                                            if let Some(link) = publication.permalink.as_ref() { a { class: "link", href: "{link}", "Open post" } }
                                            if let Some(provider_id) = publication.provider_post_id.as_ref() { " · Provider ID: {provider_id}" }
                                            if let Some(error) = publication.last_error.as_ref() { " · {error}" }
                                        }
                                    }
                                    if row.status == "scheduled" {
                                        a { class: "link small", href: "{SOCIAL_CALENDAR_PATH}?month={page.calendar.month}#scheduled-post-{row.id}", "Review or cancel the schedule" }
                                    }
                                }
                            }
                        }
                    }
                }
                {catalog_folds(page)}
                div { class: "callout", style: "margin-top:12px",
                    "A Post may link to a social account only after the Brand’s handle is recorded with "
                    code { "navigator site blog handle" } ". Encode the link once the post exists with "
                    code { "navigator site blog link" } "."
                }
            }
        },
    )
}

/// What folds away below the calendar and the list: the composer, the video upload and the schedule as tables.
fn catalog_folds(page: &BlogCatalogPage) -> Element {
    let upload_brand_choices: Vec<Choice> = page
        .brands
        .iter()
        .map(|brand| Choice::new(brand.clone(), brand.clone()))
        .collect();
    rsx! {
                details { class: "card ct-more", id: "compose-post-card", open: !page.calendar.compose_at.is_empty(),
                    summary { class: "card-head", h2 { "Schedule a Post" } span { class: "sub", "Approve the copy and choose its channels" } }
                    div { class: "card-body", {schedule_post_form(page)} }
                }
                details { class: "card ct-more", open: page.uploaded_video.is_some(),
                    summary { class: "card-head", h2 { "Upload a Brand video" } span { class: "sub", "MP4, up to 64 MiB" } }
                    div { class: "card-body",
                        FormCard {
                            title: "Upload a Brand video".to_string(),
                            action: "/app/admin/blog/video".to_string(),
                            submit_label: "Upload video".to_string(),
                            heading: Heading::H2,
                            multipart: true,
                            csrf_token: Some(page.csrf_token.clone()),
                            fields: vec![
                                Field::select("Brand", "brand_key", upload_brand_choices, None).required(),
                                Field::file("Original video (MP4, up to 64 MiB)", "file").required(),
                            ],
                        }
                        if let Some(video) = page.uploaded_video.as_ref() {
                            section { "aria-label": "Uploaded video",
                                p { "Uploaded {video.width}×{video.height}, measured {video.orientation}. Use on a Post:" }
                                pre { code {
                                    "video_asset: {video.key}\nvertical_video: {video.orientation == \"vertical\"}"
                                } }
                            }
                        }
                    }
                }
                details { class: "card ct-more",
                    summary { class: "card-head", h2 { "Publishing schedule" } span { class: "sub", "Upcoming, sent and needing attention" } }
                    div { class: "card-body", id: "publishing-schedule", {schedule_tables(page)} }
                }
    }
}

/// Where a Post's chip on the month grid leads: its card on the calendar, where a scheduled Post can be cancelled.
fn review_href(base: &str, month: &str, row: &BlogPostRow) -> String {
    if base == SOCIAL_CALENDAR_PATH {
        format!("#scheduled-post-{}", row.id)
    } else {
        format!(
            "{SOCIAL_CALENDAR_PATH}?month={month}#scheduled-post-{}",
            row.id
        )
    }
}

/// New post: the composer, opened for today on the page at `base`.
fn new_post_href(page: &BlogCatalogPage, base: &str) -> String {
    calendar_href(page, base, &page.calendar.month, Some(&page.calendar.today))
}

fn publication_tag(state: &str) -> &'static str {
    match state {
        "confirmed" | "published" => "tag green",
        "failed" | "unknown" => "tag red",
        _ => "tag amber",
    }
}

/// A Post chip's tooltip: title, Brand, UTC time, channels and each delivery's state.
fn chip_title(page: &BlogCatalogPage, row: &BlogPostRow) -> String {
    let mut parts = vec![
        row.title.clone(),
        row.brand.clone(),
        post_utc_time(row),
        post_providers(page, row),
    ];
    parts.extend(
        page.publications
            .iter()
            .filter(|item| item.post_id == row.id)
            .map(|item| format!("{}: {}", provider_label(&item.provider), item.state)),
    );
    parts.join(" · ")
}

/// The day a Post goes out, as the list shows it.
fn post_day(row: &BlogPostRow) -> String {
    chrono::DateTime::parse_from_rfc3339(&row.publish_at).map_or_else(
        |_| row.publish_at.clone(),
        |at| at.with_timezone(&Utc).format("%b %-d, %Y").to_string(),
    )
}

fn status_label(status: &str) -> String {
    let mut chars = status.chars();
    chars
        .next()
        .map(|first| {
            first
                .to_uppercase()
                .chain(chars)
                .collect::<String>()
                .replace('_', " ")
        })
        .unwrap_or_default()
}

fn status_tag(status: &str) -> &'static str {
    match status {
        "published" => "tag green",
        "scheduled" => "tag meeting",
        "failed" => "tag red",
        _ => "tag grey",
    }
}

/// The prototype's Content calendar (`PAGES.content`): this month's grid, each Post a chip on its UTC day, a day
/// opening the composer for that day.
fn month_grid(page: &BlogCatalogPage, base: &str) -> Element {
    let calendar = &page.calendar;
    let prev = calendar_href(page, base, &calendar.previous, None);
    let next = calendar_href(page, base, &calendar.next, None);
    let today = calendar_href(
        page,
        base,
        calendar.today.get(..7).unwrap_or(&calendar.month),
        None,
    );
    rsx! {
        div { class: "card", style: "overflow:hidden", "aria-label": "Monthly publishing calendar",
            div { class: "card-head", h2 { "{calendar.label}" }
                div { class: "right",
                    a { class: "icon-btn", href: "{prev}", "aria-label": "Previous month", {crate::redesign::ic("left")} }
                    a { class: "btn sm", href: "{today}", "Today" }
                    a { class: "icon-btn", href: "{next}", "aria-label": "Next month", {crate::redesign::ic("right")} }
                }
            }
            div { class: "month ct-month",
                for weekday in ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"] { div { class: "dow", "{weekday}" } }
                for (index, day) in calendar.days.iter().enumerate() {
                    if let Some(day) = day {
                        div { key: "{day}", class: if *day == calendar.today { "cell today" } else { "cell" }, style: "cursor:default",
                            a { class: "n", href: "{calendar_href(page, base, &calendar.month, Some(day))}", title: "Prepare a Post for {day} (UTC)",
                                "{day.get(8..).unwrap_or(day).trim_start_matches('0')}" }
                            for row in page.rows.iter().filter(|row| post_utc_date(row).as_ref() == Some(day)) {
                                a { class: "ev ct-blog", href: "{review_href(base, &calendar.month, row)}", title: "{chip_title(page, row)}", "{row.title}" }
                            }
                        }
                    } else {
                        div { key: "blank-{index}", class: "cell out", "aria-hidden": "true" }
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
    fn provider_labels_use_the_display_name_and_pass_unknown_providers_through() {
        assert_eq!(provider_label("tiktok"), "TikTok for Business");
        assert_eq!(provider_label("youtube"), "YouTube");
        assert_eq!(provider_label("x"), "X");
        assert_eq!(provider_label("mastodon"), "mastodon");
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_schedule_refusal_keeps_the_copy_and_resubmits_with_the_session_token() {
        let html = schedule_refusal_html(
            "vesta",
            "TOK",
            "Facebook is not connected for <vesta>.",
            vec![
                Field::text("Title", "title", "Spring filing deadlines"),
                Field::select(
                    "facebook destination",
                    "facebook",
                    vec![Choice::new("page-1", "page-1")],
                    Some("page-1".to_string()),
                ),
            ],
        );
        assert!(html.starts_with("<!doctype html>"), "a whole page: {html}");
        assert!(html.contains("<title>Review Post schedule</title>"));
        assert!(html.contains(crate::components::THEME_STYLESHEET_HREF));
        // The refusal is announced, and its text is escaped, not injected.
        assert!(html.contains(r#"role="alert""#));
        assert!(html.contains("&#60;vesta&#62;"), "{html}");
        assert!(!html.contains("<vesta>"));
        assert!(html.contains(r#"href="/app/admin/brands/vesta/edit""#));
        assert!(html.contains(r#"action="/app/api/blog/schedule""#));
        assert!(html.contains(r#"name="_csrf" value="TOK""#));
        assert!(html.contains(r#"value="Spring filing deadlines""#));
        assert!(html.contains("Approve and schedule"));
        crate::components::assert_forms_accessible(&html, "schedule_refusal_html");
    }

    #[allow(clippy::too_many_lines)]
    fn page() -> BlogCatalogPage {
        BlogCatalogPage {
            role: ViewerRole::Owner,
            brands: vec!["neon".into(), "vesta".into()],
            rows: vec![
                BlogPostRow {
                    id: "post-1".into(),
                    brand: "neon".into(),
                    slug: "welcome".into(),
                    title: "A welcome post".into(),
                    status: "scheduled".into(),
                    publish_at: "2026-10-12T09:00:00-07:00".into(),
                    video_asset: Some("img/neon/social/intro.mp4".into()),
                    video_url: Some("https://assets.example.test/intro.mp4".into()),
                    vertical_video: false,
                    tiktok_ai_generated: None,
                    video_orientation: Some("landscape".into()),
                    eligibility: vec![
                        ProviderEligibility {
                            provider: "Facebook".into(),
                            refusal: None,
                        },
                        ProviderEligibility {
                            provider: "Instagram".into(),
                            refusal: Some("it needs vertical_video: true".into()),
                        },
                    ],
                    facebook_caption: Some("Facebook copy".into()),
                    instagram_caption: Some("Instagram copy".into()),
                    threads_caption: Some("Threads copy".into()),
                    youtube_caption: Some("YouTube copy".into()),
                    tiktok_caption: None,
                    linkedin_caption: None,
                    x_caption: None,
                    selected_social_accounts: vec!["account-fb".into(), "missing".into()],
                    social_links: vec![SocialLinkRow {
                        provider: "x".into(),
                        handle: "NeonLawUSA".into(),
                        link: None,
                    }],
                },
                BlogPostRow {
                    id: "post-2".into(),
                    brand: "vesta".into(),
                    slug: "draft".into(),
                    title: "A draft".into(),
                    status: "draft".into(),
                    publish_at: "Immediately".into(),
                    video_asset: None,
                    video_url: None,
                    vertical_video: false,
                    tiktok_ai_generated: None,
                    video_orientation: None,
                    eligibility: vec![ProviderEligibility {
                        provider: "TikTok".into(),
                        refusal: Some("it needs a video".into()),
                    }],
                    facebook_caption: None,
                    instagram_caption: None,
                    threads_caption: None,
                    youtube_caption: None,
                    tiktok_caption: None,
                    linkedin_caption: None,
                    x_caption: None,
                    selected_social_accounts: vec![],
                    social_links: vec![],
                },
            ],
            social_accounts: vec![
                SocialAccountChoice {
                    id: "account-fb".into(),
                    provider_account_id: "synthetic-fb".into(),
                    brand: "neon".into(),
                    provider: "facebook".into(),
                    display_name: Some("Neon Page".into()),
                },
                SocialAccountChoice {
                    id: "account-ig".into(),
                    provider_account_id: "synthetic-ig".into(),
                    brand: "vesta".into(),
                    provider: "instagram".into(),
                    display_name: None,
                },
            ],
            publications: vec![
                SocialPublicationRow {
                    post_id: "post-1".into(),
                    provider: "facebook".into(),
                    state: "confirmed".into(),
                    provider_post_id: Some("remote-123".into()),
                    permalink: Some("https://social.example.test/remote-123".into()),
                    last_error: None,
                    updated_at: "2026-10-01T16:00:00+00:00".into(),
                },
                SocialPublicationRow {
                    post_id: "post-1".into(),
                    provider: "instagram".into(),
                    state: "failed".into(),
                    provider_post_id: None,
                    permalink: None,
                    last_error: Some("The provider could not publish this post.".into()),
                    updated_at: "2026-10-02T16:00:00+00:00".into(),
                },
            ],
            csrf_token: "csrf-example".into(),
            error: Some("Review the scheduled publication.".into()),
            uploaded_video: Some(UploadedVideo {
                key: "img/neon/social/portrait.mp4".into(),
                width: 1080,
                height: 1920,
                orientation: "vertical".into(),
            }),
            brand_filter: Some("neon".into()),
            publication_suggestions: std::collections::BTreeMap::new(),
            tokens_href: "/assets/brand.css".into(),
            firm_name: "Neon Law".into(),
            calendar: calendar_month(
                Some("2026-10"),
                None,
                NaiveDate::from_ymd_opt(2026, 10, 28).unwrap(),
            ),
            shell: crate::inbox::InboxShell::default(),
            logo: None,
        }
    }

    #[test]
    fn compose_prefills_only_its_brands_explicit_default_instant() {
        let mut calendar = page();
        calendar
            .publication_suggestions
            .insert("neon".into(), Some("2030-01-02T13:11:00+00:00".into()));
        calendar
            .publication_suggestions
            .insert("vesta".into(), Some("2030-01-02T19:45:00-08:00".into()));
        let html = dioxus_ssr::render_element(schedule_post_form(&calendar));
        assert!(html.contains("2030-01-02T13:11:00+00:00"));
        assert!(!html.contains("2030-01-02T19:45:00-08:00"));

        calendar.publication_suggestions.insert("neon".into(), None);
        let html = dioxus_ssr::render_element(schedule_post_form(&calendar));
        assert!(html.contains("No future default time on this date"));
        assert!(!html.contains("2030-01-02T13:11:00+00:00"));
    }

    #[test]
    fn calendar_query_and_catalog_remain_compatible_with_older_fields() {
        let query: ErrorQuery = serde_json::from_str(r#"{"brand_key":"neon"}"#).unwrap();
        assert!(query.month.is_none());
        assert!(query.day.is_none());
        let mut payload = serde_json::to_value(page()).unwrap();
        payload.as_object_mut().unwrap().remove("calendar");
        let old: BlogCatalogPage = serde_json::from_value(payload).unwrap();
        let html = dioxus_ssr::render_element(month_grid(&old, SOCIAL_CALENDAR_PATH));
        assert!(html.contains("Monthly publishing calendar"));
    }

    #[test]
    fn month_grid_handles_leap_days_and_year_boundaries() {
        let today = NaiveDate::from_ymd_opt(2026, 10, 28).unwrap();
        let leap = calendar_month(Some("2028-02"), Some("2028-02-29"), today);
        assert_eq!(leap.days.iter().flatten().count(), 29);
        assert_eq!(leap.days.len() % 7, 0);
        assert_eq!(leap.days[2].as_deref(), Some("2028-02-01"));
        assert_eq!(leap.compose_at, "2028-02-29T09:00:00+00:00");
        let january = calendar_month(Some("2027-01"), Some("2027-02-01"), today);
        assert_eq!(january.previous, "2026-12");
        assert_eq!(january.next, "2027-02");
        assert_eq!(calendar_month(Some("2026-1"), None, today).month, "2026-10");
        assert!(january.compose_at.is_empty());
        assert_eq!(
            calendar_month(Some("invalid"), None, today).month,
            "2026-10"
        );
    }

    #[test]
    fn calendar_groups_posts_by_utc_day_and_day_links_preserve_brand() {
        let mut calendar = page();
        calendar.rows[0].publish_at = "2026-10-12T23:30:00-07:00".into();
        assert_eq!(
            post_utc_date(&calendar.rows[0]).as_deref(),
            Some("2026-10-13")
        );
        let html = dioxus_ssr::render_element(month_grid(&calendar, SOCIAL_CALENDAR_PATH));
        for expected in [
            "October 2026",
            "Previous month",
            "Next month",
            "Today",
            "month=2026-11",
            "brand_key=neon",
            "day=2026-10-13#compose-post",
            "A welcome post",
            "06:30 UTC",
            "Facebook",
            "Instagram: failed",
        ] {
            assert!(html.contains(expected), "missing {expected}: {html}");
        }
        assert!(!html.contains("A draft"));
        assert!(
            !html.contains("<form"),
            "browsing the month never schedules a Post"
        );
    }

    #[test]
    fn choosing_a_day_prefills_explicit_utc_time_without_selecting_providers() {
        let mut calendar = page();
        calendar.calendar = calendar_month(
            Some("2026-11"),
            Some("2026-11-15"),
            NaiveDate::from_ymd_opt(2026, 10, 28).unwrap(),
        );
        let html = dioxus_ssr::render_element(schedule_post_form(&calendar));
        assert!(html.contains("2026-11-15T09:00:00+00:00"), "{html}");
        assert!(html.contains("Approve and schedule"));
        assert!(html.contains("Do not publish here"));
        assert!(html.contains("name=\"_csrf\""));
    }

    #[test]
    fn website_schedule_respects_the_active_brand_filter() {
        let mut filtered = page();
        filtered.brand_filter = Some("vesta".into());
        let html = dioxus_ssr::render_element(schedule_post_form(&filtered));
        crate::components::assert_forms_accessible(&html, "filtered schedule_post_form");
        assert!(html.contains("Schedule for vesta"), "{html}");
        assert!(html.contains("synthetic-ig"), "{html}");
        assert!(!html.contains("Schedule for neon"), "{html}");
        assert!(!html.contains("synthetic-fb"), "{html}");
        assert!(
            !html.contains("Connect or review neon social accounts"),
            "{html}"
        );
    }

    #[test]
    fn website_schedule_requires_explicit_brand_destinations_and_disclosure() {
        let mut unfiltered = page();
        unfiltered.brand_filter = None;
        let html = dioxus_ssr::render_element(schedule_post_form(&unfiltered));
        crate::components::assert_forms_accessible(&html, "schedule_post_form");
        assert!(html.contains("/app/api/blog/schedule"), "{html}");
        assert!(html.contains("name=\"_csrf\""), "{html}");
        assert!(html.contains("name=\"publish_at\""), "{html}");
        assert!(html.contains("name=\"tiktok_ai_generated\""), "{html}");
        assert!(html.contains("synthetic-fb"), "{html}");
        let neon_form = html
            .split("aria-label=\"Schedule for neon\"")
            .nth(1)
            .unwrap()
            .split("</form>")
            .next()
            .unwrap();
        assert!(neon_form.contains("synthetic-fb"), "{html}");
        assert!(!neon_form.contains("synthetic-ig"), "{html}");
        let vesta_form = html
            .split("aria-label=\"Schedule for vesta\"")
            .nth(1)
            .unwrap()
            .split("</form>")
            .next()
            .unwrap();
        assert!(vesta_form.contains("synthetic-ig"), "{html}");
        assert!(!vesta_form.contains("synthetic-fb"), "{html}");
        assert!(html.contains("Do not publish here"), "{html}");
        assert!(html.contains("Approve and schedule"), "{html}");
        assert!(html.contains("/app/inbox"), "{html}");
    }

    #[test]
    fn social_dashboard_shows_brand_media_copy_and_publication_outcomes() {
        let html = dioxus_ssr::render_element(social_dashboard_body(&page()));
        for expected in [
            "Social publishing",
            "Each Post’s channels, captions and whether it went out.",
            "A welcome post",
            "https://assets.example.test/intro.mp4",
            "Video: declared not vertical; measured landscape.",
            "Instagram: not eligible, because it needs vertical_video: true.",
            "Facebook: eligible when selected.",
            "Text-only Post.",
            "TikTok: not eligible, because it needs a video.",
            "Selected channels: 2",
            "<dd>Facebook copy</dd>",
            "<dd>Instagram copy</dd>",
            "<dd>Threads copy</dd>",
            "<dd>YouTube copy</dd>",
            "confirmed",
            "https://social.example.test/remote-123",
            "Provider ID: remote-123",
            "Details are available to an authorized administrator.",
            "No social accounts selected.",
            "No caption",
        ] {
            assert!(html.contains(expected), "missing {expected:?}: {html}");
        }
        assert!(html.contains("Open calendar"), "{html}");
        assert!(html.contains(r#"href="/app/admin/blog""#), "{html}");
    }

    #[test]
    fn social_calendar_shows_scheduled_media_and_only_the_cancel_hold() {
        let html = dioxus_ssr::render_element(social_calendar_body(&page()));
        assert!(html.contains("Publishing calendar"), "{html}");
        assert!(html.contains("Review the scheduled publication."), "{html}");
        assert!(html.contains("A welcome post"), "{html}");
        assert!(!html.contains("A draft"), "{html}");
        assert!(
            html.contains("Video: declared not vertical; measured landscape."),
            "{html}"
        );
        assert!(
            html.contains("Instagram: not eligible, because it needs vertical_video: true."),
            "{html}"
        );
        assert!(
            html.contains("/app/social/calendar/post-1/cancel"),
            "{html}"
        );
        assert!(!html.contains("reschedule"), "{html}");
        assert!(!html.contains("Markdown source"), "{html}");
        assert!(html.contains("name=\"_csrf\""), "{html}");
        assert!(html.contains("All Brands"), "{html}");
        assert!(html.contains("brand_key=neon"), "{html}");
        assert!(html.contains("brand_key=vesta"), "{html}");
        assert!(html.contains(r#"href="/app/social""#), "{html}");
        for field in [
            "facebook_caption",
            "instagram_caption",
            "threads_caption",
            "youtube_caption",
            "tiktok_caption",
            "linkedin_caption",
            "x_caption",
        ] {
            assert!(html.contains(&format!("name=\"{field}\"")), "{html}");
        }
        assert!(html.contains("Maximum 200 characters"), "{html}");
    }

    #[test]
    fn blog_catalog_is_a_projection_with_an_upload_and_its_frontmatter() {
        let html = dioxus_ssr::render_element(brand_blog_catalog_body(&page()));
        for expected in [
            "Content",
            "Review the scheduled publication.",
            "separate from matter calendars",
            "navigator site blog handle",
            "navigator site blog link",
            "NeonLawUSA",
            "link pending",
            "Upload a Brand video",
            "Original video (MP4, up to 64 MiB)",
            "Uploaded 1080×1920, measured vertical.",
            "video_asset: img/neon/social/portrait.mp4",
            "vertical_video: true",
            "A welcome post",
            "Instagram: not eligible, because it needs vertical_video: true.",
            "Open post",
            "remote-123",
            "The provider could not publish this post.",
        ] {
            assert!(html.contains(expected), "missing {expected:?}: {html}");
        }
        assert!(!html.contains("Create a Blog Post"), "{html}");
        assert!(!html.contains("body_html"), "{html}");
        assert!(html.contains("name=\"_csrf\""), "{html}");
        assert!(html.contains("multipart/form-data"), "{html}");
    }

    #[test]
    fn the_schedule_precedes_the_detailed_cards_on_every_social_page() {
        let catalog = dioxus_ssr::render_element(brand_blog_catalog_body(&page()));
        assert!(
            catalog.contains("Going out") && catalog.contains("Went out"),
            "{catalog}"
        );
        for html in [
            dioxus_ssr::render_element(social_dashboard_body(&page())),
            dioxus_ssr::render_element(social_calendar_body(&page())),
        ] {
            let schedule = html.find("Publishing schedule").expect("schedule heading");
            let first_card = html.find("team-home__cards").expect("post cards");
            assert!(
                schedule < first_card,
                "the schedule precedes the cards: {html}"
            );
            assert!(html.contains("Going out"), "{html}");
            assert!(html.contains("Went out"), "{html}");
        }
    }

    #[test]
    fn the_blog_catalog_shows_the_month_grid_then_the_posts_with_the_tables_folded_below() {
        let html = dioxus_ssr::render_element(brand_blog_catalog_body(&page()));
        let calendar = html.find("ct-month").expect("month grid");
        let posts = html.find("ct-post").expect("post list");
        let table = html.find("schedule-table").expect("schedule table");
        assert!(calendar < posts && posts < table, "{html}");
        // Month and day links stay on the catalog; review goes to the calendar.
        assert!(html.contains("/app/admin/blog?month=2026-11"), "{html}");
        assert!(html.contains("day=2026-10-12#compose-post"), "{html}");
        assert!(
            html.contains("/app/social/calendar?month=2026-10#scheduled-post-post-1"),
            "{html}"
        );
        assert!(!html.contains(r##"href="#scheduled-post-"##), "{html}");
    }

    #[test]
    fn the_schedule_separates_delivery_from_processing_and_attention() {
        let mut page = page();
        for (provider, state) in [
            ("youtube", "confirmed"),
            ("threads", "sending"),
            ("x", "unknown"),
        ] {
            page.publications.push(SocialPublicationRow {
                post_id: "post-1".into(),
                provider: provider.into(),
                state: state.into(),
                provider_post_id: None,
                permalink: None,
                last_error: None,
                updated_at: "2026-10-03T16:00:00+00:00".into(),
            });
        }

        let html = dioxus_ssr::render_element(schedule_tables(&page));
        let table = |caption: &str| {
            let start = html.find(caption).expect("schedule caption");
            html[start..].split("</table>").next().unwrap()
        };
        let upcoming = table("Going out");
        let sent = table("Went out");
        let attention = table("Needs attention");
        assert!(upcoming.contains("Scheduled"), "{upcoming}");
        assert!(upcoming.contains("Sending to Threads"), "{upcoming}");
        assert!(sent.contains("Sent to Facebook"), "{sent}");
        assert!(sent.contains("Sent to YouTube · Link pending"), "{sent}");
        assert!(!sent.contains("Could not send"), "{sent}");
        assert!(!sent.contains("outcome unknown"), "{sent}");
        assert!(
            attention.contains("Could not send to Instagram"),
            "{attention}"
        );
        assert!(
            attention.contains("X: outcome unknown, needs reconciliation"),
            "{attention}"
        );
    }
}
