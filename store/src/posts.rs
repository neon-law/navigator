//! Published and draft Blog Posts scoped to a registered Brand.
//!
//! The `post` row is the Post: its Markdown, schedule, captions, and
//! social links live in the database. The historical Posts are applied from
//! `store/seeds/neon/Post.yaml` by [`seed_post`], which only creates a
//! missing Post. [`import_source`] keeps a Post's
//! stable Brand+slug identity, so the worker's `published` promotion, the row
//! id every `social_publication` receipt is keyed by, and the receipts
//! themselves survive an edit. [`publish_scheduled`] records worker completion through the same PostgreSQL authority.

use chrono::{DateTime, SubsecRound, Utc};
pub use model::social::{validate_provider_caption, validate_publication_link};
use model::social::{
    validate_provider_link, PostReceiptKind, PostReceiptLink, PostReceiptMetadata,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::firm_capability::{FirmCapability, FirmCapabilityDecision};
use crate::persons::Role;
use crate::postgres::social::{self as authority, SocialAuthorityError};
use crate::postgres::PostgresDb;

/// PostgreSQL Posts as `row`, aliased `p` for the caller's `WHERE`.
macro_rules! pg_posts {
    () => {
        "SELECT to_jsonb(p) AS row FROM post p"
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Post {
    pub id: Uuid,
    pub brand_key: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub body_html: String,
    /// The authored Markdown; rendered and sanitized when served.
    pub body_markdown: Option<String>,
    pub status: String,
    pub publish_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub video_asset: Option<String>,
    /// The author's declaration that `video_asset` is portrait media.
    /// Historical rows without a declaration read `false`.
    pub vertical_video: bool,
    /// Explicit editorial AI-content disclosure for TikTok; absent blocks publishing.
    pub tiktok_ai_generated: Option<bool>,
    /// The orientation measured from the uploaded video's own track
    /// header, when this deployment holds the upload's [`BlogVideo`] row.
    pub video_orientation: Option<String>,
    pub facebook_caption: Option<String>,
    pub instagram_caption: Option<String>,
    pub threads_caption: Option<String>,
    pub youtube_caption: Option<String>,
    pub tiktok_caption: Option<String>,
    pub linkedin_caption: Option<String>,
    pub x_caption: Option<String>,
    /// Social account record keys chosen for this post.
    pub selected_social_accounts: Vec<String>,
    /// Digest of the editorial source last imported into this row.
    pub source_digest: Option<String>,
    /// Confirmed provider links the source carries, shown as display data.
    pub social_links: Vec<SocialLink>,
}

/// One Post's link to a social provider. Display data only: recording it never
/// sends. `account` is the Brand's [`crate::social_handles`] handle for the
/// provider, which must already exist. `post_id` and `permalink` are `None`
/// until the provider post is known, and are encoded after the fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocialLink {
    pub provider: String,
    pub account: String,
    pub post_id: Option<String>,
    pub permalink: Option<String>,
}

/// A validated public provider link, without account credentials or inferred handles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicSocialLink {
    pub provider: String,
    pub permalink: String,
}

/// Public links for this Post alone. Explicit valid links take precedence over
/// confirmed publication receipts; incomplete and unconfirmed receipts stay private.
#[must_use]
pub fn public_social_links(
    post: &Post,
    publications: &[crate::social_publications::SocialPublication],
) -> Vec<PublicSocialLink> {
    let mut links = std::collections::BTreeMap::new();
    for link in &post.social_links {
        if validate_social_link(link).is_ok() {
            if let Some(permalink) = &link.permalink {
                links
                    .entry(link.provider.clone())
                    .or_insert_with(|| permalink.clone());
            }
        }
    }
    let mut receipts: Vec<_> = publications
        .iter()
        .filter(|publication| {
            publication.post_id == post.id
                && publication.state == crate::social_publications::CONFIRMED
        })
        .collect();
    receipts.sort_by(|left, right| {
        left.provider
            .cmp(&right.provider)
            .then_with(|| right.updated_at.cmp(&left.updated_at))
            .then_with(|| left.id.cmp(&right.id))
    });
    for publication in receipts {
        let (Some(post_id), Some(permalink)) =
            (&publication.provider_post_id, &publication.permalink)
        else {
            continue;
        };
        if validate_publication_link(&publication.provider, post_id, permalink).is_ok() {
            links
                .entry(publication.provider.clone())
                .or_insert_with(|| permalink.clone());
        }
    }
    links
        .into_iter()
        .map(|(provider, permalink)| PublicSocialLink {
            provider,
            permalink,
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum PostError {
    #[error("database: {0}")]
    Db(String),
    #[error("not allowed")]
    Denied,
    #[error("the Brand was not found")]
    BrandNotFound,
    #[error("the Blog Post was not found")]
    NotFound,
    #[error("invalid Blog Post status")]
    InvalidStatus,
    #[error("social account {0} is not connected to the Brand")]
    UnavailableSocialAccount(String),
    #[error("cancel the approved social schedule before changing its Post source")]
    ApprovedSchedule,
    #[error("the Post changed during import; read its current state before retrying")]
    ConcurrentPostEdit,
    #[error("social account `{0}` belongs to another Brand")]
    CrossBrandSocialAccount(String),
    #[error("video asset `{0}` was uploaded for another Brand")]
    CrossBrandVideo(String),
    #[error("video asset `{0}` is not a registered upload in this deployment")]
    VideoAssetMissing(String),
    #[error("vertical_video is {declared}, but the uploaded video measures {measured}")]
    VideoOrientationMismatch { declared: bool, measured: String },
    #[error("{provider} is not an eligible destination: {reason}")]
    IneligibleDestination {
        provider: String,
        reason: &'static str,
    },
    #[error("the Brand has no {provider} handle recorded; record it before linking a Post to it")]
    UnknownSocialHandle { provider: String },
    #[error("the {provider} link names `{declared}`, but the Brand's handle is `{handle}`")]
    HandleMismatch {
        provider: String,
        declared: String,
        handle: String,
    },
    #[error("invalid social link: {0}")]
    InvalidSocialLink(String),
    #[error("invalid Post copy: {0}")]
    InvalidCopy(String),
    #[error("the {provider} link names {declared}, but the confirmed publication is {confirmed}")]
    ReceiptMismatch {
        provider: String,
        declared: String,
        confirmed: String,
    },
    #[error("the Post is already public; its publication time cannot move from {current} to {requested}")]
    ScheduleLocked {
        current: DateTime<Utc>,
        requested: DateTime<Utc>,
    },
}

/// Record completed publication only while the Post remains scheduled.
/// Missing, held, and already published rows are idempotent no-ops.
pub async fn publish_scheduled(_source: &ApplicationStore, post_id: Uuid) -> Result<(), PostError> {
    let pg = authority::authority().await?;
    authority::execute(&pg, sqlx::query("UPDATE post SET status='published',updated_at=now() WHERE id=$1 AND status='scheduled'").bind(post_id)).await?;
    Ok(())
}

fn scheduled_is_live(status: &str, publish_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    status == "scheduled" && publish_at.is_some_and(|at| at <= now)
}

/// Hold a future scheduled publication without deleting the Post.
///
/// Cancel is the one runtime action on a Post's schedule: a safety stop
/// before the publisher sends. [`import_source`] keeps the hold while the
/// source's schedule is unchanged; a new `publish_at` in Git schedules again.
pub async fn cancel(
    db: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Uuid,
    post_id: Uuid,
) -> Result<(), PostError> {
    let post = post_by_id(db, post_id).await?;
    authorize_brand(db, actor_role, actor_person_id, &post.brand_key).await?;
    if post.status != "scheduled" || post.publish_at.is_some_and(|at| at <= Utc::now()) {
        return Err(PostError::InvalidStatus);
    }
    let pg = authority::authority().await?;
    let query =
        sqlx::query("UPDATE post SET status = 'cancelled', updated_at = now() WHERE id = $1")
            .bind(post_id);
    authority::execute(&pg, query).await?;
    Ok(())
}

async fn authorize_brand(
    db: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Uuid,
    brand_key: &str,
) -> Result<(), PostError> {
    let brand = crate::brands::find_by_key(db, brand_key)
        .await
        .map_err(|error| PostError::Db(error.to_string()))?
        .ok_or(PostError::BrandNotFound)?;
    let Some(firm_id) = brand.firm_id else {
        return if actor_role == Role::Owner {
            Ok(())
        } else {
            Err(PostError::Denied)
        };
    };
    let decision = FirmCapability::ManageBrandContent
        .resolve(db, actor_role, Some(actor_person_id), firm_id)
        .await
        .map_err(|error| PostError::Db(error.to_string()))?;
    if decision == FirmCapabilityDecision::Allowed {
        Ok(())
    } else {
        Err(PostError::Denied)
    }
}

async fn post_by_id(_db: &ApplicationStore, post_id: Uuid) -> Result<Post, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(pg_posts!(), " WHERE p.id = $1")).bind(post_id);
    authority::maybe(&pg, query)
        .await?
        .ok_or(PostError::NotFound)
}

/// Load one Blog Post by its stable id for durable publication workflows.
pub async fn find_by_id(db: &ApplicationStore, post_id: Uuid) -> Result<Option<Post>, PostError> {
    match post_by_id(db, post_id).await {
        Ok(post) => Ok(Some(post)),
        Err(PostError::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

impl From<SocialAuthorityError> for PostError {
    fn from(value: SocialAuthorityError) -> Self {
        Self::Db(value.to_string())
    }
}

/// Public posts visible to this registered Brand, newest first.
pub async fn published_for_brand(
    _db: &ApplicationStore,
    brand_key: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Post>, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        pg_posts!(),
        " WHERE p.brand_key = $1 \
         AND (p.status = 'published' OR (p.status = 'scheduled' AND p.publish_at <= $2)) \
         AND (p.publish_at IS NULL OR p.publish_at <= $2) \
         ORDER BY p.publish_at DESC NULLS LAST, p.inserted_at DESC"
    ))
    .bind(brand_key.to_owned())
    .bind(now);
    Ok(authority::rows(&pg, query).await?)
}

/// The full catalog the actor may manage. Each row is independently checked
/// against its Brand's owning Firm.
pub async fn for_actor(
    db: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Uuid,
) -> Result<Vec<Post>, PostError> {
    let keys = manageable_brand_keys(db, actor_role, actor_person_id).await?;
    let mut posts = Vec::new();
    let now = Utc::now();
    for key in keys {
        posts.extend(
            posts_for_brand(db, &key)
                .await?
                .into_iter()
                .map(|mut post| {
                    if scheduled_is_live(&post.status, post.publish_at, now) {
                        post.status = "published".into();
                    }
                    post
                }),
        );
    }
    posts.sort_by_key(|post| std::cmp::Reverse(post.updated_at));
    Ok(posts)
}

/// Registered Firm-scoped Brand keys for which this actor has publication
/// authority. Used to build the form's selector as well as server-side writes.
pub async fn manageable_brand_keys(
    db: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Uuid,
) -> Result<Vec<String>, PostError> {
    let brands = crate::brands::all_firm_scoped(db)
        .await
        .map_err(|error| PostError::Db(error.to_string()))?;
    let mut keys = Vec::new();
    let firm_scoped = brands
        .into_iter()
        .filter_map(|brand| Some((brand.key, brand.firm_id?)));
    for (key, firm_id) in firm_scoped {
        let decision = FirmCapability::ManageBrandContent
            .resolve(db, actor_role, Some(actor_person_id), firm_id)
            .await
            .map_err(|error| PostError::Db(error.to_string()))?;
        if decision == FirmCapabilityDecision::Allowed {
            keys.push(key);
        }
    }
    Ok(keys)
}

/// One Brand's projected Post by slug, whatever its status.
pub async fn find_by_brand_slug(
    _db: &ApplicationStore,
    brand_key: &str,
    slug: &str,
) -> Result<Option<Post>, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        pg_posts!(),
        " WHERE p.brand_key = $1 AND p.slug = $2"
    ))
    .bind(brand_key.to_owned())
    .bind(slug.to_owned());
    Ok(authority::maybe(&pg, query).await?)
}

/// Every slug this Brand's projection holds, public or not.
pub async fn slugs_for_brand(
    _db: &ApplicationStore,
    brand_key: &str,
) -> Result<std::collections::HashSet<String>, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query("SELECT to_jsonb(slug) AS row FROM post WHERE brand_key = $1")
        .bind(brand_key.to_owned());
    let slugs: Vec<String> = authority::rows(&pg, query).await?;
    Ok(slugs.into_iter().collect())
}

async fn posts_for_brand(_db: &ApplicationStore, brand_key: &str) -> Result<Vec<Post>, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(concat!(
        pg_posts!(),
        " WHERE p.brand_key = $1 ORDER BY p.updated_at DESC"
    ))
    .bind(brand_key.to_owned());
    Ok(authority::rows(&pg, query).await?)
}

/// A video uploaded for one Brand's Posts, measured at upload time from the
/// MP4 track header so a Post's `vertical_video` declaration is checked
/// against the media rather than trusted.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BlogVideo {
    pub brand_key: String,
    pub object_key: String,
    pub width: u32,
    pub height: u32,
    pub orientation: String,
}

/// The orientation a displayed `width`×`height` frame measures.
#[must_use]
pub fn orientation_for(width: u32, height: u32) -> &'static str {
    match height.cmp(&width) {
        std::cmp::Ordering::Greater => "vertical",
        std::cmp::Ordering::Less => "landscape",
        std::cmp::Ordering::Equal => "square",
    }
}

/// Record an uploaded Brand video and its measured display dimensions.
pub async fn record_video(
    _db: &ApplicationStore,
    brand_key: &str,
    object_key: &str,
    width: u32,
    height: u32,
) -> Result<BlogVideo, PostError> {
    let pg = authority::authority().await?;
    let orientation = orientation_for(width, height);
    // `object_key` is unique: a second registration of one upload fails.
    let query = sqlx::query(
        "INSERT INTO blog_video (id, brand_key, object_key, width, height, orientation) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(Uuid::now_v7())
    .bind(brand_key.to_owned())
    .bind(object_key.to_owned())
    .bind(i64::from(width))
    .bind(i64::from(height))
    .bind(orientation);
    authority::execute(&pg, query).await?;
    Ok(BlogVideo {
        brand_key: brand_key.to_string(),
        object_key: object_key.to_string(),
        width,
        height,
        orientation: orientation.to_string(),
    })
}

/// The registered upload behind a video asset key, from any Brand.
pub async fn find_video(
    _db: &ApplicationStore,
    object_key: &str,
) -> Result<Option<BlogVideo>, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query("SELECT to_jsonb(v) AS row FROM blog_video v WHERE v.object_key = $1")
        .bind(object_key.to_owned());
    Ok(authority::maybe(&pg, query).await?)
}

/// Social providers whose destination needs portrait video.
const VERTICAL_VIDEO_PROVIDERS: &[&str] = &["instagram", "tiktok"];

/// Whether `provider` may receive this Post, and why not when it may not.
///
/// Instagram and TikTok need a video the deployment has measured as
/// portrait, declared `vertical_video: true`. YouTube needs a video of any
/// orientation. Facebook and Threads accept text or video. Eligibility never
/// selects an account; it only explains why a selected one is refused.
pub fn provider_eligibility(
    provider: &str,
    video_asset: Option<&str>,
    vertical_video: bool,
    video_orientation: Option<&str>,
) -> Result<(), &'static str> {
    if VERTICAL_VIDEO_PROVIDERS.contains(&provider) {
        if video_asset.is_none() {
            return Err("it needs a video");
        }
        if !vertical_video {
            return Err("it needs vertical_video: true");
        }
        return match video_orientation {
            Some("vertical") => Ok(()),
            Some(_) => Err("the uploaded video is not portrait"),
            None => Err("the video's orientation has not been measured in this deployment"),
        };
    }
    if matches!(provider, "linkedin" | "x") && video_asset.is_some() {
        return Err("LinkedIn and X publish text only; remove the video or use a different Post");
    }
    if provider == "youtube" && video_asset.is_none() {
        return Err("it needs a video");
    }
    Ok(())
}

/// One declared social destination: a provider and that provider's own
/// non-secret account id. Never a token or an internal record key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountAlias {
    pub provider: String,
    pub provider_account_id: String,
}

impl std::fmt::Display for AccountAlias {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.provider, self.provider_account_id)
    }
}

/// Per-provider caption copy a Post's source declares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SourceCaptions<'a> {
    pub facebook: Option<&'a str>,
    pub instagram: Option<&'a str>,
    pub threads: Option<&'a str>,
    pub youtube: Option<&'a str>,
    pub tiktok: Option<&'a str>,
    pub linkedin: Option<&'a str>,
    pub x: Option<&'a str>,
}

/// A Post's editorial source, already parsed, typed, and sanitized.
#[derive(Debug, Clone)]
pub struct SourcePost<'a> {
    pub brand_key: &'a str,
    pub slug: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub body_html: &'a str,
    /// The authored Markdown, when the Post is Markdown-authored.
    pub body_markdown: Option<&'a str>,
    /// `draft`, `scheduled`, or `published`.
    pub status: &'a str,
    pub publish_at: DateTime<Utc>,
    pub video_asset: Option<&'a str>,
    pub vertical_video: Option<bool>,
    pub tiktok_ai_generated: Option<bool>,
    pub captions: SourceCaptions<'a>,
    pub accounts: &'a [AccountAlias],
    /// Provider links. Each names a handle the Brand has recorded.
    pub social_links: &'a [SocialLink],
}

const TITLE_MAX: usize = 120;
const DESCRIPTION_MAX: usize = 200;

/// The copy contract every Post meets, whoever writes it: a kebab-case slug, a
/// title and description of a bounded length with no stray whitespace, a body,
/// and captions free of control characters.
fn validate_copy(post: &SourcePost<'_>) -> Result<(), PostError> {
    use crate::social_accounts::SocialProvider;
    let bad = |reason: String| Err(PostError::InvalidCopy(reason));
    let slug_ok = !post.slug.is_empty()
        && !post.slug.starts_with('-')
        && !post.slug.ends_with('-')
        && !post.slug.contains("--")
        && post
            .slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !slug_ok {
        return bad(format!("slug `{}` must be kebab-case", post.slug));
    }
    for (label, text, max) in [
        ("title", post.title, TITLE_MAX),
        ("description", post.description, DESCRIPTION_MAX),
    ] {
        if text.trim().is_empty() {
            return bad(format!("the {label} is required"));
        }
        if text != text.trim() || text.contains('\n') {
            return bad(format!("the {label} must be one trimmed line"));
        }
        if text.chars().count() > max {
            return bad(format!("the {label} is longer than {max} characters"));
        }
    }
    if post
        .body_markdown
        .unwrap_or(post.body_html)
        .trim()
        .is_empty()
    {
        return bad("the body is required".into());
    }
    for (provider, caption) in [
        (SocialProvider::Facebook, post.captions.facebook),
        (SocialProvider::Instagram, post.captions.instagram),
        (SocialProvider::Threads, post.captions.threads),
        (SocialProvider::Youtube, post.captions.youtube),
        (SocialProvider::Tiktok, post.captions.tiktok),
        (SocialProvider::Linkedin, post.captions.linkedin),
        (SocialProvider::X, post.captions.x),
    ] {
        if let Some(text) = caption {
            if text.chars().any(|c| c.is_control() && c != '\n') {
                return bad(format!(
                    "the {} caption contains a control character",
                    provider.as_str(),
                ));
            }
            validate_provider_caption(provider, text)
                .map_err(|error| PostError::InvalidCopy(error.into()))?;
        }
    }
    Ok(())
}

/// Check the shape of one link, without consulting the database: a known
/// provider, a valid handle, and, when present, a safe post id and an HTTPS
/// permalink on that provider's own host. `post_id` and `permalink` may both
/// be `None`: the link is not yet encoded.
///
/// # Errors
///
/// Why the link is refused.
pub fn validate_social_link(link: &SocialLink) -> Result<(), String> {
    validate_provider_link(
        &link.provider,
        link.post_id.as_deref(),
        link.permalink.as_deref(),
    )?;
    if !crate::social_handles::is_valid_handle(&link.account) {
        return Err(format!("the {} link has an invalid handle", link.provider));
    }
    Ok(())
}

/// Every link must be well formed and name a handle the Brand has already
/// recorded for that provider.
async fn validate_links(
    db: &ApplicationStore,
    brand_key: &str,
    links: &[SocialLink],
) -> Result<(), PostError> {
    for link in links {
        validate_social_link(link).map_err(PostError::InvalidSocialLink)?;
        let handle = crate::social_handles::find(db, brand_key, &link.provider)
            .await
            .map_err(|error| PostError::Db(error.to_string()))?
            .ok_or_else(|| PostError::UnknownSocialHandle {
                provider: link.provider.clone(),
            })?;
        if !handle.handle.eq_ignore_ascii_case(&link.account) {
            return Err(PostError::HandleMismatch {
                provider: link.provider.clone(),
                declared: link.account.clone(),
                handle: handle.handle,
            });
        }
    }
    Ok(())
}

/// Export only confirmed receipts whose public account binding can be checked.
pub async fn export_receipts(
    db: &ApplicationStore,
    brand: &str,
    slug: &str,
) -> Result<PostReceiptMetadata, PostError> {
    let post = find_by_brand_slug(db, brand, slug)
        .await?
        .ok_or(PostError::NotFound)?;
    let receipts = crate::social_publications::for_posts(db, &[post.id])
        .await
        .map_err(|error| PostError::Db(error.to_string()))?;
    let mut links = std::collections::BTreeMap::new();
    for receipt in receipts.into_iter().filter(|receipt| {
        receipt.post_id == post.id && receipt.state == crate::social_publications::CONFIRMED
    }) {
        let (Some(post_id), Some(permalink)) = (receipt.provider_post_id, receipt.permalink) else {
            continue;
        };
        let Some(handle) = crate::social_handles::find(db, brand, &receipt.provider)
            .await
            .map_err(|error| PostError::Db(error.to_string()))?
        else {
            continue;
        };
        let link = PostReceiptLink {
            provider: receipt.provider,
            account: handle.handle,
            post_id,
            permalink,
        };
        if link.validate().is_ok()
            && (link.identifies_account()
                || post.social_links.iter().any(|saved| {
                    saved.provider == link.provider
                        && saved.account.eq_ignore_ascii_case(&link.account)
                        && saved.post_id.as_deref() == Some(&link.post_id)
                        && saved.permalink.as_deref() == Some(&link.permalink)
                }))
        {
            links.insert(link.provider.clone(), link);
        }
    }
    Ok(PostReceiptMetadata {
        kind: PostReceiptKind::Post,
        brand: brand.to_string(),
        slug: slug.to_string(),
        social_links: links.into_values().collect(),
    })
}

/// Import display-only metadata without advancing a Post's schedule or delivery.
pub async fn import_receipts(
    db: &ApplicationStore,
    metadata: PostReceiptMetadata,
) -> Result<bool, PostError> {
    let post = find_by_brand_slug(db, &metadata.brand, &metadata.slug)
        .await?
        .ok_or(PostError::NotFound)?;
    let mut incoming = Vec::new();
    let mut providers = std::collections::BTreeSet::new();
    for link in metadata.social_links {
        link.validate().map_err(PostError::InvalidSocialLink)?;
        if !providers.insert(link.provider.clone()) {
            return Err(PostError::InvalidSocialLink(
                "each provider may appear only once".into(),
            ));
        }
        let conflicts_with_saved = post.social_links.iter().any(|saved| {
            saved.provider == link.provider
                && (saved.post_id.as_ref().is_some_and(|id| id != &link.post_id)
                    || !saved.account.eq_ignore_ascii_case(&link.account))
        });
        if conflicts_with_saved {
            return Err(PostError::InvalidSocialLink(format!(
                "the {} receipt conflicts with the recorded link",
                link.provider
            )));
        }
        incoming.push(SocialLink {
            provider: link.provider,
            account: link.account,
            post_id: Some(link.post_id),
            permalink: Some(link.permalink),
        });
    }
    validate_links(db, &post.brand_key, &incoming).await?;
    check_receipts(db, post.id, &incoming).await?;
    // A known receipt must also agree with the provider's public URL.
    let receipts = crate::social_publications::for_posts(db, &[post.id])
        .await
        .map_err(|error| PostError::Db(error.to_string()))?;
    for link in &incoming {
        if receipts.iter().any(|receipt| {
            receipt.provider == link.provider
                && receipt.state == crate::social_publications::CONFIRMED
                && receipt
                    .permalink
                    .as_ref()
                    .is_some_and(|url| Some(url) != link.permalink.as_ref())
        }) {
            return Err(PostError::InvalidSocialLink(format!(
                "the {} URL conflicts with the confirmed receipt",
                link.provider
            )));
        }
    }
    let mut links = post.social_links.clone();
    for link in incoming {
        if let Some(saved) = links
            .iter_mut()
            .find(|saved| saved.provider == link.provider)
        {
            *saved = link;
        } else {
            links.push(link);
        }
    }
    if links == post.social_links {
        return Ok(false);
    }
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "UPDATE post SET social_links = $2, updated_at = now() WHERE id = $1 AND social_links = $3",
    )
    .bind(post.id)
    .bind(sqlx::types::Json(links))
    .bind(sqlx::types::Json(post.social_links));
    if authority::execute(&pg, query).await? == 0 {
        return Err(PostError::InvalidSocialLink(
            "the Post's links changed during import; read the current links before retrying".into(),
        ));
    }
    Ok(true)
}

/// Encode a Post's link to one provider after the fact. The provider and the
/// Brand's recorded handle are required; the permalink is derived from the
/// handle and `provider_post_id` when the provider's permalink is determined by
/// them (X), or taken from `permalink` otherwise. Replaces any earlier link to
/// that provider and never sends.
///
/// # Errors
///
/// A Post or handle that does not exist, a malformed or contradicted link, or a
/// database failure.
pub async fn encode_social_link(
    db: &ApplicationStore,
    post_id: Uuid,
    provider: &str,
    provider_post_id: &str,
    permalink: Option<&str>,
) -> Result<SocialLink, PostError> {
    let post = post_by_id(db, post_id).await?;
    let handle = crate::social_handles::find(db, &post.brand_key, provider)
        .await
        .map_err(|error| PostError::Db(error.to_string()))?
        .ok_or_else(|| PostError::UnknownSocialHandle {
            provider: provider.to_string(),
        })?;
    let permalink = permalink.map(str::to_string).or_else(|| {
        crate::social_handles::derived_permalink(provider, &handle.handle, provider_post_id)
    });
    let link = SocialLink {
        provider: provider.to_string(),
        account: handle.handle,
        post_id: Some(provider_post_id.to_string()),
        permalink,
    };
    validate_social_link(&link).map_err(PostError::InvalidSocialLink)?;
    check_receipts(db, post_id, std::slice::from_ref(&link)).await?;
    let mut links: Vec<SocialLink> = post
        .social_links
        .into_iter()
        .filter(|existing| existing.provider != provider)
        .collect();
    links.push(link.clone());
    links.sort_by(|a, b| a.provider.cmp(&b.provider));
    set_links(post_id, &links, None).await?;
    Ok(link)
}

/// Apply one seeded Post: create it when its Brand+slug is new, and leave an
/// existing Post alone. Seeds are initial data, so the database stays the
/// authority once a Post exists; an edit made there is never overwritten by a
/// later boot, and a link encoded after the fact survives.
///
/// # Errors
///
/// A Brand that is not a compiled Brand, or any refusal [`import_source`]
/// raises for the Post's copy, links, or schedule.
pub async fn seed_post(
    db: &ApplicationStore,
    post: &SourcePost<'_>,
    now: DateTime<Utc>,
) -> Result<ImportChange, PostError> {
    if crate::seed::compiled_brand_name(post.brand_key).is_none() {
        return Err(PostError::InvalidCopy(format!(
            "`{}` is not a registered Brand",
            post.brand_key
        )));
    }
    if find_by_brand_slug(db, post.brand_key, post.slug)
        .await?
        .is_some()
    {
        return Ok(ImportChange::Unchanged);
    }
    import_source(db, post, now)
        .await
        .map(|result| result.change)
}

/// What one import did to the projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportChange {
    /// The Brand+slug identity was new.
    Created,
    /// Article copy, media, or captions changed. Runtime state was kept.
    Editorial,
    /// The status or a not-yet-public publication time changed.
    Schedule,
    /// Only the confirmed social links changed: display data, never a send.
    Receipts,
    /// The source matches the projection; nothing was written.
    Unchanged,
}

/// The outcome of importing one source Post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportResult {
    pub post_id: Uuid,
    pub change: ImportChange,
    /// The projection's status after the import.
    pub status: String,
    /// The publication time at the precision stored in PostgreSQL.
    pub publish_at: DateTime<Utc>,
    /// True when the Post now waits on a future social publication.
    pub social_scheduled: bool,
    /// Declared accounts this deployment has not connected for the Brand.
    pub unresolved_accounts: Vec<String>,
}

/// One Social Account connection a declared alias names, from any Brand.
#[derive(Deserialize)]
struct AliasAccount {
    id: String,
    brand_key: String,
    status: String,
}

async fn alias_accounts(
    _db: &ApplicationStore,
    alias: &AccountAlias,
) -> Result<Vec<AliasAccount>, PostError> {
    let pg = authority::authority().await?;
    let query = sqlx::query(
        "SELECT jsonb_build_object('id', id, 'brand_key', brand_key, 'status', status) AS row \
         FROM social_account WHERE provider = $1 AND provider_account_id = $2",
    )
    .bind(alias.provider.clone())
    .bind(alias.provider_account_id.clone());
    Ok(authority::rows(&pg, query).await?)
}

async fn resolve_accounts(
    db: &ApplicationStore,
    brand_key: &str,
    accounts: &[AccountAlias],
) -> Result<(Vec<(String, String)>, Vec<String>), PostError> {
    let mut resolved = Vec::new();
    let mut unresolved = Vec::new();
    for alias in accounts {
        let rows = alias_accounts(db, alias).await?;
        if rows.iter().any(|row| row.brand_key != brand_key) {
            return Err(PostError::CrossBrandSocialAccount(alias.to_string()));
        }
        match rows.into_iter().find(|row| row.status == "connected") {
            Some(row) => resolved.push((alias.provider.clone(), row.id)),
            None => unresolved.push(alias.to_string()),
        }
    }
    Ok((resolved, unresolved))
}

/// Refuse a link whose provider post id contradicts this deployment's own
/// confirmed publication for the same Post and provider.
async fn check_receipts(
    db: &ApplicationStore,
    post_id: Uuid,
    links: &[SocialLink],
) -> Result<(), PostError> {
    if links.is_empty() {
        return Ok(());
    }
    let confirmed = crate::social_publications::for_posts(db, &[post_id])
        .await
        .map_err(|error| PostError::Db(error.to_string()))?;
    for link in links {
        if let Some(publication) = confirmed.iter().find(|row| {
            row.provider == link.provider && row.state == crate::social_publications::CONFIRMED
        }) {
            let confirmed_id = publication.provider_post_id.clone().unwrap_or_default();
            let Some(declared) = link.post_id.as_deref() else {
                continue;
            };
            if confirmed_id != declared {
                return Err(PostError::ReceiptMismatch {
                    provider: link.provider.clone(),
                    declared: declared.to_string(),
                    confirmed: confirmed_id,
                });
            }
        }
    }
    Ok(())
}

fn source_digest(post: &SourcePost<'_>, selected: &[String]) -> String {
    let mut source = String::new();
    for part in [
        post.title,
        post.description,
        post.body_html,
        post.status,
        &post.publish_at.to_rfc3339(),
        post.video_asset.unwrap_or_default(),
        &post.vertical_video.unwrap_or(false).to_string(),
        post.captions.facebook.unwrap_or_default(),
        post.captions.instagram.unwrap_or_default(),
        post.captions.threads.unwrap_or_default(),
        post.captions.youtube.unwrap_or_default(),
        &selected.join(","),
    ] {
        source.push_str(&part.len().to_string());
        source.push(':');
        source.push_str(part);
    }
    if let Some(markdown) = post.body_markdown {
        source.push_str("body_markdown:");
        source.push_str(&markdown.len().to_string());
        source.push(':');
        source.push_str(markdown);
    }
    if let Some(disclosure) = post.tiktok_ai_generated {
        source.push_str(if disclosure {
            "tiktok_ai_generated:true"
        } else {
            "tiktok_ai_generated:false"
        });
    }
    for (name, caption) in [
        ("tiktok_caption:", post.captions.tiktok),
        ("linkedin_caption:", post.captions.linkedin),
        ("x_caption:", post.captions.x),
    ] {
        // Existing source with no override retains its import identity.
        if let Some(caption) = caption {
            source.push_str(name);
            source.push_str(&caption.len().to_string());
            source.push(':');
            source.push_str(caption);
        }
    }
    crate::assets::sha256_hex(source.as_bytes())
}

/// Write one approved Post source into its Brand's projection.
///
/// The identity is Brand+slug, so a repeat import updates the same row and
/// every `social_publication` receipt keyed by that row survives. A source
/// edit never re-sends anything: an already-public Post keeps its status and
/// publication time, and a new `scheduled` Post whose time has passed is
/// imported as `published` with no social send. Only a future `scheduled`
/// time leaves the Post waiting on the social publisher.
///
/// # Errors
///
/// Refuses a declared account or video that belongs to another Brand, a
/// video whose measured orientation contradicts `vertical_video`, a selected
/// destination the media cannot satisfy, and a move of an already-public
/// Post's publication time.
pub async fn import_source(
    db: &ApplicationStore,
    post: &SourcePost<'_>,
    now: DateTime<Utc>,
) -> Result<ImportResult, PostError> {
    let existing = find_by_brand_slug(db, post.brand_key, post.slug).await?;
    import_post_source(db, post, now, existing.as_ref(), false).await
}

/// Apply a reviewed Markdown source against the same projection read by its
/// authorized caller. An existing social schedule keeps its approved copy and
/// a public Post cannot return to draft through this import.
///
/// # Errors
/// Refuses unavailable accounts, concurrent projection changes and the same
/// invalid or out-of-scope content as [`import_source`].
pub async fn import_authored_source(
    db: &ApplicationStore,
    post: &SourcePost<'_>,
    now: DateTime<Utc>,
    existing: Option<&Post>,
) -> Result<ImportResult, PostError> {
    import_post_source(db, post, now, existing, true).await
}

#[allow(clippy::too_many_lines)]
async fn import_post_source(
    db: &ApplicationStore,
    post: &SourcePost<'_>,
    now: DateTime<Utc>,
    existing: Option<&Post>,
    authored: bool,
) -> Result<ImportResult, PostError> {
    if !matches!(post.status, "draft" | "scheduled" | "published") {
        return Err(PostError::InvalidStatus);
    }
    validate_copy(post)?;
    validate_links(db, post.brand_key, post.social_links).await?;
    let video = match post.video_asset {
        Some(key) => find_video(db, key).await?,
        None => None,
    };
    if let (Some(key), Some(video)) = (post.video_asset, video.as_ref()) {
        if video.brand_key != post.brand_key {
            return Err(PostError::CrossBrandVideo(key.to_string()));
        }
        if let Some(declared) = post.vertical_video {
            if declared != (video.orientation == "vertical") {
                return Err(PostError::VideoOrientationMismatch {
                    declared,
                    measured: video.orientation.clone(),
                });
            }
        }
    }
    let orientation = video.as_ref().map(|video| video.orientation.clone());
    let (resolved, unresolved_accounts) =
        resolve_accounts(db, post.brand_key, post.accounts).await?;
    if post.status != "draft" {
        for (provider, _) in &resolved {
            if provider == "tiktok" && post.tiktok_ai_generated.is_none() {
                return Err(PostError::IneligibleDestination {
                    provider: provider.clone(),
                    reason: "declare tiktok_ai_generated: true or false",
                });
            }
            if let (Some(key), None) = (post.video_asset, video.as_ref()) {
                return Err(PostError::VideoAssetMissing(key.to_string()));
            }
            provider_eligibility(
                provider,
                post.video_asset,
                post.vertical_video.unwrap_or(false),
                orientation.as_deref(),
            )
            .map_err(|reason| PostError::IneligibleDestination {
                provider: provider.clone(),
                reason,
            })?;
        }
    }
    if authored {
        if let Some(account) = unresolved_accounts.first() {
            return Err(PostError::UnavailableSocialAccount(account.clone()));
        }
    }
    let selected: Vec<String> = resolved.into_iter().map(|(_, key)| key).collect();
    // SQLx stores PostgreSQL timestamps with microsecond precision.
    let publish_at = post.publish_at.trunc_subsecs(6);

    let source_status = match post.status {
        // A due import records the website publication without a social send.
        "scheduled" if publish_at <= now => "published",
        // Authored aliases can propose destinations. Only the explicit
        // scheduling command admits a Post with destinations to the worker.
        "scheduled" if authored && !selected.is_empty() => "draft",
        status => status,
    };
    let (id, status, change) = match existing {
        None => (
            Uuid::now_v7(),
            source_status.to_string(),
            ImportChange::Created,
        ),
        Some(row) => {
            let id = row.id;
            check_receipts(db, id, post.social_links).await?;
            let links_changed = row.social_links != post.social_links;
            let current_at = row.publish_at;
            let live = row.status == "published"
                || (row.status == "scheduled" && current_at.is_some_and(|at| at <= now));
            if authored && live && source_status == "draft" {
                return Err(PostError::InvalidStatus);
            }
            let digest = source_digest(post, &selected);
            let held = row.status == "cancelled"
                && source_status == "scheduled"
                && current_at == Some(publish_at);
            let approved_replay = authored
                && row.status == "scheduled"
                && current_at == Some(publish_at)
                && row.source_digest.as_deref() == Some(digest.as_str());
            let status = if held || approved_replay {
                row.status.clone()
            } else if live && source_status != "draft" {
                if current_at != Some(publish_at) {
                    return Err(PostError::ScheduleLocked {
                        current: current_at.unwrap_or(publish_at),
                        requested: publish_at,
                    });
                }
                row.status.clone()
            } else {
                source_status.to_string()
            };
            if row.source_digest.as_deref() == Some(digest.as_str()) && row.status == status {
                if links_changed {
                    (id, status, ImportChange::Receipts)
                } else {
                    (id, status, ImportChange::Unchanged)
                }
            } else if row.status != status || current_at != Some(publish_at) {
                (id, status, ImportChange::Schedule)
            } else {
                (id, status, ImportChange::Editorial)
            }
        }
    };
    if authored
        && matches!(change, ImportChange::Schedule | ImportChange::Editorial)
        && existing.is_some_and(|row| {
            row.status == "scheduled" && !row.selected_social_accounts.is_empty()
        })
    {
        return Err(PostError::ApprovedSchedule);
    }
    let expected_update = existing.filter(|_| authored).map(|row| row.updated_at);
    let social_scheduled = status == "scheduled" && publish_at > now && !selected.is_empty();
    let result = ImportResult {
        post_id: id,
        change,
        status: status.clone(),
        publish_at,
        social_scheduled,
        unresolved_accounts,
    };
    if change == ImportChange::Unchanged {
        return Ok(result);
    }
    if change == ImportChange::Receipts {
        set_links(id, post.social_links, expected_update).await?;
        return Ok(result);
    }
    let digest = source_digest(post, &selected);
    let pg = authority::authority().await?;
    let write = Written {
        id,
        status,
        orientation,
        selected,
        digest,
    };
    let created = change == ImportChange::Created;
    let written = write_pg(&pg, post, write, created, expected_update).await?;
    match (written, authored, created) {
        (0, true, _) => Err(PostError::ConcurrentPostEdit),
        // Classify the source against the concurrent import's new row.
        (0, false, true) => Box::pin(import_source(db, post, now)).await,
        _ => Ok(result),
    }
}

/// The columns an import decides beyond its source.
struct Written {
    id: Uuid,
    status: String,
    orientation: Option<String>,
    selected: Vec<String>,
    digest: String,
}

/// Replace a Post's social links without sending to any provider.
async fn set_links(
    id: Uuid,
    links: &[SocialLink],
    expected_update: Option<DateTime<Utc>>,
) -> Result<(), PostError> {
    let pg = authority::authority().await?;
    let update = sqlx::query(
        "UPDATE post SET social_links = $2, updated_at = now()
         WHERE id = $1 AND ($3::timestamptz IS NULL OR updated_at = $3)",
    )
    .bind(id)
    .bind(sqlx::types::Json(links))
    .bind(expected_update);
    if authority::execute(&pg, update).await? == 0 {
        return Err(PostError::ConcurrentPostEdit);
    }
    Ok(())
}

/// Create or update one imported Post in PostgreSQL; returns the rows
/// written. The unique Brand+slug decides a race over the creation: the
/// loser writes nothing.
async fn write_pg(
    pg: &PostgresDb,
    post: &SourcePost<'_>,
    write: Written,
    created: bool,
    expected_update: Option<DateTime<Utc>>,
) -> Result<u64, SocialAuthorityError> {
    let sql = if created {
        "INSERT INTO post (id, brand_key, slug, title, description, body_html, body_markdown, \
         status, publish_at, video_asset, vertical_video, tiktok_ai_generated, video_orientation, \
         facebook_caption, instagram_caption, threads_caption, youtube_caption, \
         selected_social_accounts, source_digest, social_links, tiktok_caption, linkedin_caption, x_caption, \
         inserted_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, \
         $18, $19, $20, $21, $22, $23, now(), now()) ON CONFLICT (brand_key, slug) DO NOTHING"
    } else {
        "UPDATE post SET brand_key = $2, slug = $3, title = $4, description = $5, \
         body_html = $6, body_markdown = $7, status = $8, publish_at = $9, video_asset = $10, \
         vertical_video = $11, tiktok_ai_generated = $12, video_orientation = $13, \
         facebook_caption = $14, instagram_caption = $15, threads_caption = $16, \
         youtube_caption = $17, selected_social_accounts = $18, source_digest = $19, \
         social_links = $20, tiktok_caption = $21, linkedin_caption = $22, x_caption = $23, \
         updated_at = now() WHERE id = $1 AND ($24::timestamptz IS NULL OR updated_at = $24)"
    };
    let query = sqlx::query(sql)
        .bind(write.id)
        .bind(post.brand_key.to_owned())
        .bind(post.slug.to_owned())
        .bind(post.title.to_owned())
        .bind(post.description.to_owned())
        .bind(post.body_html.to_owned())
        .bind(post.body_markdown.map(str::to_owned))
        .bind(write.status)
        .bind(post.publish_at)
        .bind(post.video_asset.map(str::to_owned))
        .bind(post.vertical_video.unwrap_or(false))
        .bind(post.tiktok_ai_generated)
        .bind(write.orientation)
        .bind(post.captions.facebook.map(str::to_owned))
        .bind(post.captions.instagram.map(str::to_owned))
        .bind(post.captions.threads.map(str::to_owned))
        .bind(post.captions.youtube.map(str::to_owned))
        .bind(write.selected)
        .bind(write.digest)
        .bind(sqlx::types::Json(post.social_links.to_vec()))
        .bind(post.captions.tiktok.map(str::to_owned))
        .bind(post.captions.linkedin.map(str::to_owned))
        .bind(post.captions.x.map(str::to_owned));
    let query = if created {
        query
    } else {
        query.bind(expected_update)
    };
    authority::execute(pg, query).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{persons::NewPerson, test_support};

    #[test]
    fn scheduled_posts_are_live_only_at_or_after_their_time() {
        let publish_at = Utc::now();
        assert!(!scheduled_is_live(
            "scheduled",
            Some(publish_at),
            publish_at - chrono::Duration::seconds(1)
        ));
        assert!(scheduled_is_live("scheduled", Some(publish_at), publish_at));
        assert!(!scheduled_is_live(
            "cancelled",
            Some(publish_at),
            publish_at
        ));
    }

    async fn practice(db: &ApplicationStore, label: &str) -> (Uuid, Uuid, String) {
        let key = format!("{label}-brand");
        let (firm_id, admin_id) = test_support::seed_firm_with_new_brand(db, &key).await;
        (firm_id, admin_id, key)
    }

    async fn insert_test_post(
        db: &ApplicationStore,
        brand: &str,
        slug: &str,
        status: &str,
        publish_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Uuid {
        let mut post = source(brand, slug, slug);
        post.status = status;
        post.publish_at = publish_at;
        import_source(db, &post, now).await.unwrap().post_id
    }

    #[tokio::test]
    async fn public_links_for_database_posts_include_confirmed_receipts_without_handles_or_seed_edits(
    ) {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, _, brand) = practice(&db, "generated-public-links").await;
            let now = Utc::now();
            let first = insert_test_post(
                &db,
                &brand,
                "generated",
                "published",
                now - chrono::Duration::hours(1),
                now,
            )
            .await;
            let other = insert_test_post(
                &db,
                &brand,
                "other",
                "published",
                now - chrono::Duration::hours(1),
                now,
            )
            .await;
            for (post, provider, remote, url) in [
                (
                    first,
                    "facebook",
                    "fb-receipt",
                    Some("https://www.facebook.com/synthetic/posts/fb-receipt"),
                ),
                (
                    first,
                    "tiktok",
                    "tt-receipt",
                    Some("https://www.tiktok.com/@synthetic/video/tt-receipt"),
                ),
                (first, "instagram", "ig-receipt", None),
                (
                    other,
                    "youtube",
                    "other-receipt",
                    Some("https://www.youtube.com/watch?v=other-receipt"),
                ),
            ] {
                crate::social_publications::admit(&db, post, provider)
                    .await
                    .unwrap();
                crate::social_publications::mark_confirmed(&db, post, provider, remote, url)
                    .await
                    .unwrap();
            }
            crate::social_publications::admit(&db, first, "threads")
                .await
                .unwrap();
            crate::social_publications::mark_failed(&db, first, "threads", "synthetic failure")
                .await
                .unwrap();
            let posts = published_for_brand(&db, &brand, now).await.unwrap();
            let post = posts.iter().find(|post| post.id == first).unwrap();
            assert!(post.social_links.is_empty());
            assert!(crate::social_handles::find(&db, &brand, "facebook")
                .await
                .unwrap()
                .is_none());
            let receipts = crate::social_publications::for_posts(&db, &[first, other])
                .await
                .unwrap();
            let links = public_social_links(post, &receipts);
            assert_eq!(
                links
                    .iter()
                    .map(|link| link.provider.as_str())
                    .collect::<Vec<_>>(),
                ["facebook", "tiktok"]
            );
            assert_eq!(
                links[0].permalink,
                "https://www.facebook.com/synthetic/posts/fb-receipt"
            );
            assert_eq!(
                links[1].permalink,
                "https://www.tiktok.com/@synthetic/video/tt-receipt"
            );
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn public_links_preserve_manual_precedence_and_reject_unconfirmed_or_invalid_receipts() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, _, brand) = practice(&db, "public-link-validation").await;
            let now = Utc::now();
            let id = insert_test_post(
                &db,
                &brand,
                "generated",
                "published",
                now - chrono::Duration::hours(1),
                now,
            )
            .await;
            let mut post = find_by_id(&db, id).await.unwrap().unwrap();
            let manual = SocialLink {
                provider: "facebook".into(),
                account: "synthetic-page".into(),
                post_id: Some("manual".into()),
                permalink: Some("https://www.facebook.com/synthetic/posts/manual".into()),
            };
            post.social_links = vec![manual.clone(), manual];
            let receipt = crate::social_publications::SocialPublication {
                id: "synthetic-receipt".into(),
                post_id: id,
                provider: "facebook".into(),
                state: crate::social_publications::CONFIRMED.into(),
                attempt_count: 1,
                provider_task_id: None,
                provider_post_id: Some("receipt".into()),
                permalink: Some("https://www.facebook.com/synthetic/posts/receipt".into()),
                last_error: None,
                last_attempt_at: None,
                inserted_at: now,
                updated_at: now,
            };
            // Two receipts for one provider publish the newer; a tie is
            // settled the same way every time.
            let sibling = |id: &str, age: i64| crate::social_publications::SocialPublication {
                id: id.into(),
                permalink: Some(format!("https://www.facebook.com/synthetic/posts/{id}")),
                updated_at: now - chrono::Duration::hours(age),
                ..receipt.clone()
            };
            let mut bare = post.clone();
            bare.social_links.clear();
            let newest = |receipts: &[_]| public_social_links(&bare, receipts).remove(0).permalink;
            assert!(newest(&[sibling("old", 2), sibling("new", 1)]).ends_with("/new"));
            assert!(newest(&[sibling("b", 1), sibling("a", 1)]).ends_with("/a"));
            assert_eq!(
                public_social_links(&post, std::slice::from_ref(&receipt)),
                vec![PublicSocialLink {
                    provider: "facebook".into(),
                    permalink: "https://www.facebook.com/synthetic/posts/manual".into()
                }]
            );
            post.social_links.clear();
            for mut invalid in [
                crate::social_publications::SocialPublication {
                    state: "unknown".into(),
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    state: "sending".into(),
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    state: "failed".into(),
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    provider_post_id: None,
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    provider_post_id: Some("unsafe/id".into()),
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    permalink: None,
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    permalink: Some("https://example.test/fake".into()),
                    ..receipt.clone()
                },
                crate::social_publications::SocialPublication {
                    post_id: Uuid::now_v7(),
                    ..receipt.clone()
                },
            ] {
                assert!(
                    public_social_links(&post, &[invalid.clone()]).is_empty(),
                    "{invalid:?}"
                );
                invalid.provider = "unknown".into();
                assert!(public_social_links(&post, &[invalid]).is_empty());
            }
            let mut reverse = vec![
                receipt.clone(),
                crate::social_publications::SocialPublication {
                    provider: "tiktok".into(),
                    permalink: Some("https://www.tiktok.com/@synthetic/video/receipt".into()),
                    ..receipt
                },
            ];
            let ordered = public_social_links(&post, &reverse);
            reverse.reverse();
            assert_eq!(public_social_links(&post, &reverse), ordered);
        })
        .await;
    }

    #[tokio::test]
    async fn same_slug_is_brand_scoped_and_future_or_draft_posts_are_private() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, _, brand_a) = practice(&db, "a").await;
            let (_, _, brand_b) = practice(&db, "b").await;
            let now = Utc::now();
            let past = now - chrono::Duration::days(1);
            insert_test_post(&db, &brand_a, "same-slug", "published", past, now).await;
            insert_test_post(
                &db,
                &brand_a,
                "future",
                "published",
                now + chrono::Duration::days(1),
                now,
            )
            .await;
            let scheduled_at = now + chrono::Duration::days(2);
            insert_test_post(&db, &brand_a, "scheduled", "scheduled", scheduled_at, now).await;
            insert_test_post(&db, &brand_a, "draft", "draft", past, now).await;
            insert_test_post(&db, &brand_b, "same-slug", "published", past, now).await;

            let a = published_for_brand(&db, &brand_a, now).await.unwrap();
            let b = published_for_brand(&db, &brand_b, now).await.unwrap();
            assert_eq!(a.len(), 1);
            assert_eq!(b.len(), 1);
            assert_eq!(a[0].slug, "same-slug");
            let after_schedule =
                published_for_brand(&db, &brand_a, scheduled_at + chrono::Duration::seconds(1))
                    .await
                    .unwrap();
            assert!(after_schedule.iter().any(|post| post.slug == "scheduled"));
            assert_eq!(b[0].slug, "same-slug");
            assert_ne!(a[0].id, b[0].id);
            let slugs = slugs_for_brand(&db, &brand_a).await.unwrap();
            assert_eq!(
                slugs.len(),
                4,
                "the projection knows drafts and future Posts too"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_due_article_stays_public_when_its_social_send_failed() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            let publish_at = now + chrono::Duration::hours(1);
            let id = insert_test_post(&db, "vesta", "due", "scheduled", publish_at, now).await;
            crate::social_publications::admit(&db, id, "facebook")
                .await
                .unwrap();
            crate::social_publications::mark_failed(
                &db,
                id,
                "facebook",
                "synthetic provider failure",
            )
            .await
            .unwrap();
            let later = publish_at + chrono::Duration::minutes(5);
            let public = published_for_brand(&db, "vesta", later).await.unwrap();
            assert_eq!(
                public.len(),
                1,
                "the article does not wait on social delivery"
            );
            assert_eq!(
                public[0].status, "scheduled",
                "the worker status is unchanged"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn firm_admin_catalog_is_isolated_and_owner_sees_all_firms() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, admin_a, brand_a) = practice(&db, "catalog-a").await;
            let (_, _, brand_b) = practice(&db, "catalog-b").await;
            let owner = crate::persons::create(
                &db,
                &NewPerson::with_role("Catalog Owner", "catalog-owner@example.com", Role::Owner),
            )
            .await
            .unwrap();
            let now = Utc::now();
            insert_test_post(&db, &brand_a, "one", "draft", now, now).await;
            insert_test_post(&db, &brand_b, "two", "draft", now, now).await;

            let a = for_actor(&db, Role::Admin, admin_a).await.unwrap();
            assert_eq!(a.len(), 1);
            assert_eq!(a[0].brand_key, brand_a);
            assert_eq!(
                for_actor(&db, Role::Owner, owner.id).await.unwrap().len(),
                2
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_due_scheduled_post_lists_as_published_and_an_unknown_status_is_refused() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, admin, brand) = practice(&db, "due-scheduled").await;
            let due = Utc::now() - chrono::Duration::minutes(1);
            let imported = due - chrono::Duration::hours(1);
            insert_test_post(&db, &brand, "due", "scheduled", due, imported).await;
            let catalog = for_actor(&db, Role::Admin, admin).await.unwrap();
            assert_eq!(catalog.len(), 1);
            assert_eq!(catalog[0].status, "published");

            let mut held = source(&brand, "held", "Held");
            held.status = "cancelled";
            let refused = import_source(&db, &held, due).await;
            assert!(matches!(refused, Err(PostError::InvalidStatus)));
        })
        .await;
    }

    #[tokio::test]
    async fn cancel_is_firm_scoped_and_holds_until_the_source_reschedules() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, admin_a, brand_a) = practice(&db, "schedule-a").await;
            let (_, admin_b, _) = practice(&db, "schedule-b").await;
            let now = Utc::now().trunc_subsecs(6) + chrono::Duration::nanoseconds(123);
            let first_time = now + chrono::Duration::days(3);
            let mut post = source(&brand_a, "scheduled", "Scheduled");
            post.status = "scheduled";
            post.publish_at = first_time;
            let id = import_source(&db, &post, now).await.unwrap().post_id;
            assert!(matches!(
                cancel(&db, Role::Admin, admin_b, id).await,
                Err(PostError::Denied)
            ));
            cancel(&db, Role::Admin, admin_a, id).await.unwrap();
            assert_eq!(
                find_by_id(&db, id).await.unwrap().unwrap().status,
                "cancelled"
            );
            let repeat = import_source(&db, &post, now).await.unwrap();
            assert_eq!(repeat.status, "cancelled", "a repeat import keeps the hold");
            assert!(!repeat.social_scheduled);
            post.publish_at = first_time + chrono::Duration::days(1);
            let moved = import_source(&db, &post, now).await.unwrap();
            assert_eq!(
                moved.status, "scheduled",
                "a new time in Git schedules again"
            );
            assert_eq!(moved.change, ImportChange::Schedule);
            publish_scheduled(&db, id).await.unwrap();
            assert_eq!(
                find_by_id(&db, id).await.unwrap().unwrap().status,
                "published"
            );
            assert!(matches!(
                cancel(&db, Role::Admin, admin_a, id).await,
                Err(PostError::InvalidStatus)
            ));
            publish_scheduled(&db, id).await.unwrap();
            assert!(find_by_id(&db, Uuid::new_v4()).await.unwrap().is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn historical_blog_post_without_platform_fields_remains_readable() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, _, brand) = practice(&db, "historical-fields").await;
            let id = Uuid::now_v7();
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query("INSERT INTO post (id,brand_key,slug,title,description,body_html,status) VALUES ($1,$2,'older','Older','','','draft')")
                .bind(id).bind(&brand).execute(pg.pool()).await.unwrap();
            let post = post_by_id(&db, id).await.unwrap();
        assert_eq!(post.brand_key, brand);
        assert_eq!(post.video_asset, None);
        assert_eq!(post.tiktok_ai_generated, None);
        assert_eq!(post.facebook_caption, None);
        assert_eq!(post.instagram_caption, None);
        assert_eq!(post.threads_caption, None);
        assert_eq!(post.youtube_caption, None);
        assert!(post.selected_social_accounts.is_empty());
        assert!(posts_for_brand(&db, &brand)
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == id));
            }).await;
    }

    #[tokio::test]
    async fn platform_captions_round_trip_through_the_import() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let mut post = source("neon", "platform-content", "Platform content");
            post.status = "draft";
            let long_caption = "Approved synthetic copy 🌿. ".repeat(10);
            post.captions = SourceCaptions {
                facebook: Some("Facebook text"),
                instagram: Some("Instagram text"),
                threads: Some("Threads text"),
                youtube: Some("YouTube text"),
                tiktok: Some(&long_caption),
                linkedin: Some(&long_caption),
                x: Some("X exact text"),
            };
            let id = import_source(&db, &post, Utc::now()).await.unwrap().post_id;
            let created = find_by_id(&db, id).await.unwrap().unwrap();
            assert_eq!(created.facebook_caption.as_deref(), Some("Facebook text"));
            assert_eq!(created.instagram_caption.as_deref(), Some("Instagram text"));
            assert_eq!(created.threads_caption.as_deref(), Some("Threads text"));
            assert_eq!(created.youtube_caption.as_deref(), Some("YouTube text"));
            assert_eq!(
                created.tiktok_caption.as_deref(),
                Some(long_caption.as_str())
            );
            assert_eq!(
                created.linkedin_caption.as_deref(),
                Some(long_caption.as_str())
            );
            assert_eq!(created.x_caption.as_deref(), Some("X exact text"));
            assert_eq!(created.description, post.description);
            let too_long = "🌿".repeat(1101);
            post.captions.tiktok = Some(&too_long);
            assert!(matches!(
                import_source(&db, &post, Utc::now()).await,
                Err(PostError::InvalidCopy(_))
            ));
            assert_eq!(
                find_by_id(&db, id).await.unwrap().unwrap().tiktok_caption,
                created.tiktok_caption
            );
        })
        .await;
    }

    fn source<'a>(brand: &'a str, slug: &'a str, title: &'a str) -> SourcePost<'a> {
        SourcePost {
            brand_key: brand,
            slug,
            title,
            description: "Synthetic description",
            body_html: "<p>Synthetic</p>",
            body_markdown: None,
            status: "published",
            publish_at: "2026-01-02T09:00:00-08:00"
                .parse::<DateTime<chrono::FixedOffset>>()
                .unwrap()
                .with_timezone(&Utc),
            video_asset: None,
            vertical_video: None,
            tiktok_ai_generated: None,
            captions: SourceCaptions::default(),
            accounts: &[],
            social_links: &[],
        }
    }

    #[test]
    fn disclosure_preserves_legacy_digest_and_invalidates_changed_editorial_choice() {
        let mut post = source("synthetic", "legacy", "Legacy");
        let legacy = source_digest(&post, &[]);
        assert_eq!(
            legacy,
            "7b07da4f66b698203f4aceae8df6c3fddb1ea506c128d1e6ddcf68862721bd82"
        );
        post.tiktok_ai_generated = Some(false);
        let disclosed = source_digest(&post, &[]);
        assert_ne!(legacy, disclosed);
        post.tiktok_ai_generated = Some(true);
        assert_ne!(disclosed, source_digest(&post, &[]));
    }

    async fn connect_account(
        db: &ApplicationStore,
        admin: Uuid,
        brand: &str,
        provider: crate::social_accounts::SocialProvider,
        remote: &str,
    ) -> String {
        let kms = cloud::FakeKms::new("synthetic-import-key");
        crate::social_accounts::connect(
            db,
            crate::social_accounts::ConnectSocialAccount {
                actor_role: Role::Admin,
                actor_person_id: admin,
                brand_key: brand,
                provider,
                provider_account_id: remote,
                display_name: None,
                scopes: &["synthetic_scope".to_string()],
                expires_at: None,
                access_token: "synthetic-token",
                refresh_token: None,
            },
            &kms,
        )
        .await
        .unwrap()
        .id
    }

    fn alias(provider: &str, remote: &str) -> AccountAlias {
        AccountAlias {
            provider: provider.into(),
            provider_account_id: remote.into(),
        }
    }

    #[tokio::test]
    async fn repeat_import_is_idempotent_and_source_edits_keep_the_row_and_its_receipts() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            let first = import_source(&db, &source("neon", "welcome", "Welcome"), now)
                .await
                .unwrap();
            assert_eq!(first.change, ImportChange::Created);
            let before = find_by_id(&db, first.post_id).await.unwrap().unwrap();
            let again = import_source(&db, &source("neon", "welcome", "Welcome"), now)
                .await
                .unwrap();
            assert_eq!(again.change, ImportChange::Unchanged);
            assert_eq!(again.post_id, first.post_id);
            let unchanged = find_by_id(&db, first.post_id).await.unwrap().unwrap();
            assert_eq!(
                unchanged.updated_at, before.updated_at,
                "a repeat import writes nothing"
            );

            crate::social_publications::admit(&db, first.post_id, "facebook")
                .await
                .unwrap();
            // Confirmed directly, so the test does not depend on the worker's write API.
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE social_publication SET state='confirmed', provider_post_id=$2, permalink=$3 WHERE post_id=$1 AND provider='facebook'")
                .bind(first.post_id).bind("synthetic-remote-1")
                .bind("https://www.facebook.com/synthetic/posts/1")
                .execute(pg.pool()).await.unwrap();

            let edited = import_source(&db, &source("neon", "welcome", "Welcome, revised"), now)
                .await
                .unwrap();
            assert_eq!(edited.change, ImportChange::Editorial);
            assert_eq!(edited.post_id, first.post_id);
            assert!(
                !edited.social_scheduled,
                "an edit is never a publishing request"
            );
            let row = find_by_id(&db, first.post_id).await.unwrap().unwrap();
            assert_eq!(row.title, "Welcome, revised");
            assert_ne!(
                row.source_digest, before.source_digest,
                "the revision is recorded"
            );
            let receipts = crate::social_publications::for_posts(&db, &[first.post_id])
                .await
                .unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(receipts[0].state, "confirmed");
            assert_eq!(
                receipts[0].provider_post_id.as_deref(),
                Some("synthetic-remote-1")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn authored_post_replays_without_resending_and_refuses_stale_or_approved_edits() {
        use crate::social_publications::{admit, due_or_future_scheduled, for_posts, Admission};

        test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;
            let (_, admin, brand) = practice(&db, "authored-post").await;
            let now = Utc::now();
            let mut post = source(&brand, "authored", "Authored");
            post.status = "scheduled";
            post.publish_at = now + chrono::Duration::days(1);
            post.body_markdown = Some("The reviewed **article**.");
            let accounts = [alias("facebook", "synthetic-page")];
            post.accounts = &accounts;
            assert!(matches!(
                import_authored_source(&db, &post, now, None).await,
                Err(PostError::UnavailableSocialAccount(_))
            ));
            assert!(find_by_brand_slug(&db, &brand, post.slug)
                .await
                .unwrap()
                .is_none());
            connect_account(
                &db,
                admin,
                &brand,
                crate::social_accounts::SocialProvider::Facebook,
                "synthetic-page",
            )
            .await;
            let written = import_authored_source(&db, &post, now, None).await.unwrap();
            let saved = find_by_id(&db, written.post_id).await.unwrap().unwrap();
            assert_eq!(saved.body_markdown.as_deref(), post.body_markdown);
            assert_eq!(saved.status, "draft");
            assert_eq!(saved.selected_social_accounts.len(), 1);
            assert!(!written.social_scheduled);
            assert!(due_or_future_scheduled(&db, 10).await.unwrap().is_empty());
            assert!(for_posts(&db, &[written.post_id]).await.unwrap().is_empty());
            let repeat = import_authored_source(&db, &post, now, Some(&saved))
                .await
                .unwrap();
            assert_eq!(repeat.change, ImportChange::Unchanged);
            assert!(matches!(
                import_authored_source(&db, &post, now, None).await,
                Err(PostError::ConcurrentPostEdit)
            ));

            let approved = import_source(&db, &post, now).await.unwrap();
            assert!(approved.social_scheduled);
            let scheduled = find_by_id(&db, written.post_id).await.unwrap().unwrap();
            let approved_replay = import_authored_source(&db, &post, now, Some(&scheduled))
                .await
                .unwrap();
            assert_eq!(approved_replay.change, ImportChange::Unchanged);
            post.title = "Changed while scheduled";
            assert!(matches!(
                import_authored_source(&db, &post, now, Some(&scheduled)).await,
                Err(PostError::ApprovedSchedule)
            ));
            publish_scheduled(&db, written.post_id).await.unwrap();
            let published = find_by_id(&db, written.post_id).await.unwrap().unwrap();
            let admission = admit(&db, written.post_id, "facebook").await.unwrap();
            let receipts = for_posts(&db, &[written.post_id]).await.unwrap();
            assert_eq!(receipts.len(), 1);
            assert_eq!(admission, Admission::Admitted(receipts[0].clone()));
            let now = post.publish_at + chrono::Duration::minutes(1);
            post.status = "draft";
            assert!(matches!(
                import_authored_source(&db, &post, now, Some(&published)).await,
                Err(PostError::InvalidStatus)
            ));
            post.status = "published";
            let edited = import_authored_source(&db, &post, now, Some(&published))
                .await
                .unwrap();
            assert_eq!(edited.change, ImportChange::Editorial);
            assert!(!edited.social_scheduled);

            post.title = "Stale edit";
            assert!(matches!(
                import_authored_source(&db, &post, now, Some(&published)).await,
                Err(PostError::ConcurrentPostEdit)
            ));
            assert!(matches!(
                set_links(written.post_id, &[], Some(published.updated_at)).await,
                Err(PostError::ConcurrentPostEdit)
            ));
            assert_eq!(for_posts(&db, &[written.post_id]).await.unwrap(), receipts);
            let current = find_by_id(&db, written.post_id).await.unwrap().unwrap();
            assert_eq!(current.title, "Changed while scheduled");
            assert_eq!(current.publish_at, published.publish_at);
        })
        .await;
    }

    fn link(provider: &str, post_id: &str) -> SocialLink {
        SocialLink {
            provider: provider.into(),
            account: "synthetic-page".into(),
            post_id: Some(post_id.into()),
            permalink: Some(format!(
                "https://www.facebook.com/synthetic/posts/{post_id}"
            )),
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn exported_receipts_apply_only_link_metadata_to_the_matching_brand() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let pg_for_sweep = PostgresDb::application().await.unwrap();
            let now = Utc::now();
            let from = import_source(&db, &source("neon", "receipts", "Receipts"), now)
                .await
                .unwrap()
                .post_id;
            let to = import_source(&db, &source("neon", "staging", "Staged copy"), now)
                .await
                .unwrap()
                .post_id;
            let other = import_source(&db, &source("vesta", "staging", "Another Brand"), now)
                .await
                .unwrap()
                .post_id;

            for (brand, provider, handle) in [
                ("neon", "facebook", "synthetic"),
                ("neon", "instagram", "synthetic"),
                ("neon", "threads", "synthetic"),
                ("neon", "tiktok", "synthetic"),
                ("vesta", "facebook", "other"),
            ] {
                crate::social_handles::set(&db, brand, provider, handle)
                    .await
                    .unwrap();
            }
            for provider in ["tiktok", "threads", "instagram", "facebook"] {
                crate::social_publications::admit(&db, from, provider)
                    .await
                    .unwrap();
            }
            for (provider, url) in [
                (
                    "facebook",
                    "https://www.facebook.com/synthetic/posts/remote-7",
                ),
                ("instagram", "https://www.instagram.com/p/remote-7/"),
                (
                    "tiktok",
                    "https://www.tiktok.com/@old-account/video/remote-7",
                ),
            ] {
                crate::social_publications::mark_confirmed(
                    &db,
                    from,
                    provider,
                    "remote-7",
                    Some(url),
                )
                .await
                .unwrap();
            }
            let mut metadata = export_receipts(&db, "neon", "receipts").await.unwrap();
            assert_eq!(
                metadata,
                export_receipts(&db, "neon", "receipts").await.unwrap()
            );
            assert_eq!(metadata.social_links.len(), 1);
            assert_eq!(metadata.social_links[0].provider, "facebook");
            metadata.slug = "staging".into();
            metadata.brand = "vesta".into();
            let serialize =
                |metadata: &PostReceiptMetadata| serde_json::to_value(metadata).unwrap();
            let read = |payload| serde_json::from_value::<PostReceiptMetadata>(payload).unwrap();
            assert!(matches!(
                import_receipts(&db, read(serialize(&metadata))).await,
                Err(PostError::HandleMismatch { .. })
            ));
            assert!(find_by_id(&db, other)
                .await
                .unwrap()
                .unwrap()
                .social_links
                .is_empty());

            metadata.brand = "neon".into();
            let mut unsafe_metadata = read(serialize(&metadata));
            unsafe_metadata.social_links[0]
                .permalink
                .push_str("?access_token=unexpected");
            assert!(import_receipts(&db, unsafe_metadata).await.is_err());
            let before = find_by_id(&db, to).await.unwrap().unwrap();
            assert!(import_receipts(&db, read(serialize(&metadata)))
                .await
                .unwrap());
            assert!(!import_receipts(&db, read(serialize(&metadata)))
                .await
                .unwrap());
            let after = find_by_id(&db, to).await.unwrap().unwrap();
            assert_eq!(after.status, before.status);
            assert_eq!(after.publish_at, before.publish_at);
            assert_eq!(after.source_digest, before.source_digest);
            assert_eq!(after.body_markdown, before.body_markdown);
            assert_eq!(public_social_links(&after, &[]).len(), 1);
            // A link with no public address yet, or an unusable one, stays private.
            let mut unlinked = after.clone();
            unlinked.social_links[0].permalink = None;
            unlinked.social_links.push(SocialLink {
                account: "not a handle".into(),
                ..after.social_links[0].clone()
            });
            assert!(public_social_links(&unlinked, &[]).is_empty());
            assert!(crate::social_publications::for_posts(&db, &[to])
                .await
                .unwrap()
                .is_empty());

            let mut duplicated = read(serialize(&metadata));
            let twin =
                serde_json::from_value(serde_json::to_value(&duplicated.social_links[0]).unwrap())
                    .unwrap();
            duplicated.social_links.push(twin);
            assert!(matches!(
                import_receipts(&db, duplicated).await,
                Err(PostError::InvalidSocialLink(_))
            ));
            let mut conflicting = read(serialize(&metadata));
            conflicting.social_links[0].post_id = "remote-8".into();
            conflicting.social_links[0].permalink =
                "https://www.facebook.com/synthetic/posts/remote-8".into();
            let refused = import_receipts(&db, conflicting).await;
            assert!(
                matches!(refused, Err(PostError::InvalidSocialLink(_))),
                "a recorded link is not silently replaced by another post id"
            );
            let mut missing = read(serialize(&metadata));
            missing.slug = "no-such-post".into();
            assert!(matches!(
                import_receipts(&db, missing).await,
                Err(PostError::NotFound)
            ));
            let mut wrong_url = read(serialize(&metadata));
            wrong_url.slug = "receipts".into();
            wrong_url.social_links[0].permalink =
                "https://www.facebook.com/synthetic/posts/remote-7?ref=other".into();
            assert!(
                import_receipts(&db, wrong_url).await.is_err(),
                "a confirmed receipt's URL wins over an imported one"
            );
            let mut other_route = read(serialize(&metadata));
            other_route.slug = "receipts".into();
            other_route.social_links[0].permalink =
                "https://www.facebook.com/synthetic/videos/remote-7".into();
            let reason = import_receipts(&db, other_route).await.unwrap_err();
            assert!(matches!(reason, PostError::InvalidSocialLink(_)));
            assert!(reason.to_string().contains("confirmed receipt"), "{reason}");

            let payload = serialize(&metadata);
            crate::fault_sweep_tests::sweep(&pg_for_sweep, "receipt import", move |db, _| {
                let metadata = serde_json::from_value(payload.clone()).unwrap();
                async move { import_receipts(&db, metadata).await.is_err() }
            })
            .await;

            // Instagram's URL names no account, so its receipt is exported
            // only once the Post itself carries the same link.
            let url = Some("https://www.instagram.com/p/remote-7/");
            encode_social_link(&db, from, "instagram", "remote-7", url)
                .await
                .unwrap();
            let exported = export_receipts(&db, "neon", "receipts").await.unwrap();
            let providers: Vec<_> = exported
                .social_links
                .iter()
                .map(|link| link.provider.as_str())
                .collect();
            assert_eq!(providers, ["facebook", "instagram"]);
        })
        .await;
    }

    #[tokio::test]
    async fn a_receipt_only_change_is_display_data_and_never_a_publishing_request() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now().trunc_subsecs(6) + chrono::Duration::nanoseconds(123);
            crate::social_handles::set(&db, "neon", "facebook", "synthetic-page")
                .await
                .unwrap();
            let mut post = source("neon", "receipts", "Receipts");
            post.status = "scheduled";
            post.publish_at = now + chrono::Duration::hours(1);
            let first = import_source(&db, &post, now).await.unwrap();
            crate::social_publications::admit(&db, first.post_id, "facebook")
                .await
                .unwrap();
            // Confirmed directly, so the test does not depend on the worker's write API.
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE social_publication SET state='confirmed', provider_post_id=$2, permalink=$3 WHERE post_id=$1 AND provider='facebook'")
                .bind(first.post_id).bind("remote-7")
                .bind("https://www.facebook.com/synthetic/posts/remote-7")
                .execute(pg.pool()).await.unwrap();
            let later = post.publish_at + chrono::Duration::hours(1);
            sqlx::query("UPDATE post SET status='published' WHERE id=$1")
                .bind(first.post_id).execute(pg.pool()).await.unwrap();
            let before = find_by_id(&db, first.post_id).await.unwrap().unwrap();

            let links = [link("facebook", "remote-7")];
            post.social_links = &links;
            let receipts = import_source(&db, &post, later).await.unwrap();
            assert_eq!(receipts.change, ImportChange::Receipts);
            assert!(!receipts.social_scheduled);
            let after = find_by_id(&db, first.post_id).await.unwrap().unwrap();
            assert_eq!(after.social_links, links.to_vec());
            assert_eq!(after.status, "published");
            assert_eq!(after.publish_at, before.publish_at);
            assert_eq!(after.source_digest, before.source_digest);
            assert_eq!(
                import_source(&db, &post, later).await.unwrap().change,
                ImportChange::Unchanged,
                "a repeated receipt import writes nothing"
            );
            let publications = crate::social_publications::for_posts(&db, &[first.post_id])
                .await
                .unwrap();
            assert_eq!(publications.len(), 1);
            assert_eq!(publications[0].attempt_count, 1, "nothing was re-admitted");

            let unnumbered = [crate::posts::SocialLink {
                post_id: None,
                ..links[0].clone()
            }];
            check_receipts(&db, first.post_id, &unnumbered)
                .await
                .unwrap();
            let wrong = [link("facebook", "someone-else")];
            post.social_links = &wrong;
            assert!(matches!(
                import_source(&db, &post, later).await,
                Err(PostError::ReceiptMismatch { .. })
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn the_same_slug_imports_independently_for_two_brands() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            let vesta = import_source(&db, &source("vesta", "hello", "Vesta hello"), now)
                .await
                .unwrap();
            let daybridge =
                import_source(&db, &source("daybridge", "hello", "Daybridge hello"), now)
                    .await
                    .unwrap();
            assert_ne!(vesta.post_id, daybridge.post_id);
            import_source(&db, &source("vesta", "hello", "Vesta hello, revised"), now)
                .await
                .unwrap();
            let daybridge_row = published_for_brand(&db, "daybridge", now).await.unwrap();
            assert_eq!(daybridge_row.len(), 1);
            assert_eq!(daybridge_row[0].title, "Daybridge hello");
            let vesta_row = published_for_brand(&db, "vesta", now).await.unwrap();
            assert_eq!(vesta_row[0].title, "Vesta hello, revised");
        })
        .await;
    }

    #[tokio::test]
    async fn scheduling_is_future_only_and_a_public_post_keeps_its_runtime_status_and_time() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now().trunc_subsecs(6) + chrono::Duration::nanoseconds(123);
            let mut past = source("neon", "past", "Past");
            past.status = "scheduled";
            past.publish_at = now - chrono::Duration::hours(1);
            let imported = import_source(&db, &past, now).await.unwrap();
            assert_eq!(
                imported.status, "published",
                "a passed time publishes with no send"
            );
            assert!(!imported.social_scheduled);

            let mut future = source("neon", "future", "Future");
            future.status = "scheduled";
            future.publish_at = now + chrono::Duration::hours(2);
            let scheduled = import_source(&db, &future, now).await.unwrap();
            assert_eq!(scheduled.status, "scheduled");
            let stored = find_by_id(&db, scheduled.post_id).await.unwrap().unwrap();
            assert_eq!(stored.publish_at, Some(scheduled.publish_at));
            assert_eq!(scheduled.publish_at, future.publish_at.trunc_subsecs(6));
            assert_ne!(scheduled.publish_at, future.publish_at);
            assert!(published_for_brand(&db, "neon", now)
                .await
                .unwrap()
                .iter()
                .all(|post| post.slug != "future"));

            // The worker promotes the due post; the unchanged source keeps it.
            let later = future.publish_at + chrono::Duration::minutes(1);
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE post SET status='published' WHERE id=$1")
                .bind(scheduled.post_id)
                .execute(pg.pool())
                .await
                .unwrap();
            let kept = import_source(&db, &future, later).await.unwrap();
            assert_eq!(kept.status, "published");

            let mut moved = future.clone();
            moved.publish_at = later + chrono::Duration::days(1);
            assert!(matches!(
                import_source(&db, &moved, later).await,
                Err(PostError::ScheduleLocked { .. })
            ));
            let mut drafted = future.clone();
            drafted.status = "draft";
            assert_eq!(
                import_source(&db, &drafted, later).await.unwrap().status,
                "draft",
                "the source may still withdraw a public article"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn declared_video_must_be_this_brands_measured_upload() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, admin, brand) = practice(&db, "video").await;
            let (_, _, other) = practice(&db, "other-video").await;
            connect_account(
                &db,
                admin,
                &brand,
                crate::social_accounts::SocialProvider::Instagram,
                "synthetic-ig",
            )
            .await;
            let portrait = format!("img/{brand}/social/portrait.mp4");
            let landscape = format!("img/{brand}/social/landscape.mp4");
            let foreign = format!("img/{other}/social/foreign.mp4");
            let registered = record_video(&db, &brand, &portrait, 1080, 1920)
                .await
                .unwrap();
            assert_eq!(
                (
                    registered.width,
                    registered.height,
                    registered.orientation.as_str()
                ),
                (1080, 1920, "vertical")
            );
            assert!(record_video(&db, &brand, &portrait, 1080, 1920)
                .await
                .is_err());
            record_video(&db, &brand, &landscape, 1920, 1080)
                .await
                .unwrap();
            record_video(&db, &other, &foreign, 1080, 1920)
                .await
                .unwrap();
            let accounts = [alias("instagram", "synthetic-ig")];
            let now = Utc::now();
            let mut post = source(&brand, "video", "Video");
            post.status = "scheduled";
            post.publish_at = now + chrono::Duration::days(1);
            post.accounts = &accounts;

            post.video_asset = Some(&portrait);
            post.vertical_video = Some(true);
            let ok = import_source(&db, &post, now).await.unwrap();
            assert!(ok.social_scheduled);
            let row = find_by_id(&db, ok.post_id).await.unwrap().unwrap();
            assert!(row.vertical_video);
            assert_eq!(row.video_orientation.as_deref(), Some("vertical"));
            assert_eq!(row.video_asset.as_deref(), Some(portrait.as_str()));
            assert_eq!(row.selected_social_accounts.len(), 1);

            // A source that declares no orientation takes the measured one.
            let mut unstated = source(&brand, "unstated", "Unstated");
            unstated.video_asset = Some(&portrait);
            assert!(unstated.vertical_video.is_none());
            let measured = import_source(&db, &unstated, now).await.unwrap();
            let row = find_by_id(&db, measured.post_id).await.unwrap().unwrap();
            assert_eq!(row.video_orientation.as_deref(), Some("vertical"));

            post.video_asset = Some(&landscape);
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::VideoOrientationMismatch { declared: true, .. })
            ));
            post.video_asset = Some(&portrait);
            post.vertical_video = Some(false);
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::VideoOrientationMismatch {
                    declared: false,
                    ..
                })
            ));
            post.vertical_video = Some(true);
            post.video_asset = Some(&foreign);
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::CrossBrandVideo(_))
            ));
            let dangling = format!("img/{brand}/social/never-uploaded.mp4");
            post.video_asset = Some(&dangling);
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::VideoAssetMissing(_))
            ));
            post.video_asset = None;
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::IneligibleDestination { .. })
            ));
            post.status = "draft";
            post.video_asset = Some(&dangling);
            assert!(
                import_source(&db, &post, now).await.is_ok(),
                "a draft may be incomplete"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn declared_accounts_resolve_only_within_their_brand() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, admin_a, brand_a) = practice(&db, "alias-a").await;
            let (_, admin_b, brand_b) = practice(&db, "alias-b").await;
            connect_account(
                &db,
                admin_a,
                &brand_a,
                crate::social_accounts::SocialProvider::Facebook,
                "synthetic-page-a",
            )
            .await;
            connect_account(
                &db,
                admin_b,
                &brand_b,
                crate::social_accounts::SocialProvider::Facebook,
                "synthetic-page-b",
            )
            .await;
            let now = Utc::now();
            let crossing = [alias("facebook", "synthetic-page-b")];
            let mut post = source(&brand_a, "aliases", "Aliases");
            post.accounts = &crossing;
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::CrossBrandSocialAccount(_))
            ));
            let mixed = [
                alias("facebook", "synthetic-page-a"),
                alias("threads", "not-connected-here"),
            ];
            post.accounts = &mixed;
            let imported = import_source(&db, &post, now).await.unwrap();
            assert_eq!(
                imported.unresolved_accounts,
                vec!["threads:not-connected-here"]
            );
            let row = find_by_id(&db, imported.post_id).await.unwrap().unwrap();
            assert_eq!(row.selected_social_accounts.len(), 1);
        })
        .await;
    }

    #[test]
    fn provider_eligibility_explains_each_refusal() {
        let key = Some("img/vesta/social/a.mp4");
        assert!(provider_eligibility("facebook", None, false, None).is_ok());
        assert!(provider_eligibility("threads", None, false, None).is_ok());
        assert_eq!(
            provider_eligibility("youtube", None, false, None),
            Err("it needs a video")
        );
        assert!(provider_eligibility("youtube", key, false, Some("landscape")).is_ok());
        for provider in ["instagram", "tiktok"] {
            assert_eq!(
                provider_eligibility(provider, None, true, None),
                Err("it needs a video")
            );
            assert_eq!(
                provider_eligibility(provider, key, false, Some("vertical")),
                Err("it needs vertical_video: true")
            );
            assert_eq!(
                provider_eligibility(provider, key, true, Some("landscape")),
                Err("the uploaded video is not portrait")
            );
            assert!(provider_eligibility(provider, key, true, None).is_err());
            assert!(provider_eligibility(provider, key, true, Some("vertical")).is_ok());
        }
        for provider in ["linkedin", "x"] {
            assert!(provider_eligibility(provider, None, false, None).is_ok());
            assert!(provider_eligibility(provider, key, false, Some("landscape")).is_err());
        }
    }

    #[tokio::test]
    async fn find_and_manageable_keys_cover_owner_and_admin() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let (_, admin, brand) = practice(&db, "legacy-import").await;
            let imported = import_source(
                &db,
                &source("neon", "legacy-welcome", "Legacy welcome"),
                Utc::now(),
            )
            .await
            .unwrap();
            let found = find_by_id(&db, imported.post_id).await.unwrap();
            assert_eq!(
                found.as_ref().map(|row| row.slug.as_str()),
                Some("legacy-welcome")
            );
            assert!(find_by_id(&db, Uuid::now_v7()).await.unwrap().is_none());
            let admin_keys = manageable_brand_keys(&db, Role::Admin, admin)
                .await
                .unwrap();
            assert!(admin_keys.contains(&brand));
            let owner = crate::persons::create(
                &db,
                &NewPerson::with_role(
                    "Legacy Owner",
                    format!("legacy-owner-{}@example.com", Uuid::now_v7()),
                    Role::Owner,
                ),
            )
            .await
            .unwrap();
            let owner_keys = manageable_brand_keys(&db, Role::Owner, owner.id)
                .await
                .unwrap();
            assert!(owner_keys.contains(&brand));
        })
        .await;
    }

    #[tokio::test]
    async fn a_social_link_may_only_name_a_handle_the_brand_already_holds() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            // Nullable: the link is declared before the provider post exists.
            let pending = [SocialLink {
                provider: "x".into(),
                account: "NeonLawUSA".into(),
                post_id: None,
                permalink: None,
            }];
            let mut post = source("neon", "handles", "Handles");
            post.social_links = &pending;
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::UnknownSocialHandle { .. })
            ));
            crate::social_handles::set(&db, "neon", "x", "NeonLawUSA")
                .await
                .unwrap();
            let id = import_source(&db, &post, now).await.unwrap().post_id;
            let stored = find_by_id(&db, id).await.unwrap().unwrap();
            assert_eq!(stored.social_links, pending.to_vec());

            let other = [SocialLink {
                account: "SomeoneElse".into(),
                ..pending[0].clone()
            }];
            post.social_links = &other;
            assert!(matches!(
                import_source(&db, &post, now).await,
                Err(PostError::HandleMismatch { .. })
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn the_x_link_is_encoded_after_the_fact_from_the_handle() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            crate::social_handles::set(&db, "neon", "x", "NeonLawUSA")
                .await
                .unwrap();
            let id = import_source(&db, &source("neon", "later", "Later"), now)
                .await
                .unwrap()
                .post_id;
            let link = encode_social_link(&db, id, "x", "1850000000000000000", None)
                .await
                .unwrap();
            assert_eq!(
                link.permalink.as_deref(),
                Some("https://x.com/NeonLawUSA/status/1850000000000000000")
            );
            let stored = find_by_id(&db, id).await.unwrap().unwrap();
            assert_eq!(stored.social_links, vec![link.clone()]);
            crate::social_handles::set(&db, "neon", "facebook", "synthetic")
                .await
                .unwrap();
            let url = Some("https://www.facebook.com/synthetic/posts/sample");
            let earlier = encode_social_link(&db, id, "facebook", "sample", url)
                .await
                .unwrap();
            let stored = find_by_id(&db, id).await.unwrap().unwrap();
            assert_eq!(stored.social_links, vec![earlier, link]);
            assert!(matches!(
                encode_social_link(&db, id, "tiktok", "1", None).await,
                Err(PostError::UnknownSocialHandle { .. })
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn a_seeded_post_is_created_once_and_never_overwritten() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            let post = source("neon", "seeded", "Seeded");
            assert_eq!(
                seed_post(&db, &post, now).await.unwrap(),
                ImportChange::Created
            );
            let id = find_by_brand_slug(&db, "neon", "seeded")
                .await
                .unwrap()
                .unwrap()
                .id;
            let edited = source("neon", "seeded", "Seeded, edited in the database");
            let pg = PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE post SET title='Edited in the database' WHERE id=$1")
                .bind(id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(
                seed_post(&db, &edited, now).await.unwrap(),
                ImportChange::Unchanged
            );
            let stored = find_by_id(&db, id).await.unwrap().unwrap();
            assert_eq!(stored.title, "Edited in the database");
            assert!(matches!(
                seed_post(&db, &source("not-a-brand", "x", "X"), now).await,
                Err(PostError::InvalidCopy(_))
            ));
        })
        .await;
    }

    #[tokio::test]
    async fn copy_that_breaks_the_contract_is_refused() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            test_support::seed_compiled_brands_postgres(&db).await;

            let now = Utc::now();
            let long = "x".repeat(DESCRIPTION_MAX + 1);
            for (label, post) in [
                ("slug", source("neon", "Not_Kebab", "T")),
                ("blank title", source("neon", "ok", "  ")),
                ("padded title", source("neon", "ok", " padded ")),
                (
                    "long description",
                    SourcePost {
                        description: &long,
                        ..source("neon", "ok", "T")
                    },
                ),
                (
                    "control character in a caption",
                    SourcePost {
                        captions: SourceCaptions {
                            facebook: Some("bell\u{7}"),
                            ..SourceCaptions::default()
                        },
                        ..source("neon", "ok", "T")
                    },
                ),
                (
                    "empty body",
                    SourcePost {
                        body_html: " ",
                        ..source("neon", "ok", "T")
                    },
                ),
            ] {
                let refused = import_source(&db, &post, now).await;
                assert!(
                    matches!(refused, Err(PostError::InvalidCopy(_))),
                    "{label} should be refused"
                );
            }
        })
        .await;
    }

    #[test]
    fn x_permalinks_must_live_on_x() {
        let ok = SocialLink {
            provider: "x".into(),
            account: "NeonLawUSA".into(),
            post_id: Some("1".into()),
            permalink: Some("https://x.com/NeonLawUSA/status/1".into()),
        };
        assert!(validate_social_link(&ok).is_ok());
        let wrong_host = SocialLink {
            permalink: Some("https://example.com/NeonLawUSA/status/1".into()),
            ..ok
        };
        assert!(validate_social_link(&wrong_host).is_err());
        let bad_handle = SocialLink {
            account: "not a handle!".into(),
            permalink: None,
            post_id: None,
            ..wrong_host
        };
        assert_eq!(
            validate_social_link(&bad_handle),
            Err("the x link has an invalid handle".into())
        );
    }

    #[test]
    fn a_frame_s_orientation_follows_its_longer_side() {
        assert_eq!(orientation_for(1080, 1920), "vertical");
        assert_eq!(orientation_for(1920, 1080), "landscape");
        assert_eq!(orientation_for(1080, 1080), "square");
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // Each post reader and writer meets the same hidden tables.
    async fn a_read_the_store_refuses_is_an_error_and_leaves_the_post_alone() {
        use test_support::{hide_table, restore_table};
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let (_, admin, brand) = practice(&db, "refused-reads").await;
            let post = source(&brand, "receipts", "Receipts");
            let id = import_source(&db, &post, Utc::now()).await.unwrap().post_id;
            crate::social_handles::set(&db, &brand, "facebook", "synthetic")
                .await
                .unwrap();
            crate::social_publications::admit(&db, id, "facebook")
                .await
                .unwrap();
            let url = "https://www.facebook.com/synthetic/posts/remote-7";
            crate::social_publications::mark_confirmed(&db, id, "facebook", "remote-7", Some(url))
                .await
                .unwrap();
            let before = find_by_id(&db, id).await.unwrap();
            let receipt = || PostReceiptMetadata {
                kind: PostReceiptKind::Post,
                brand: brand.clone(),
                slug: "receipts".into(),
                social_links: vec![PostReceiptLink {
                    provider: "facebook".into(),
                    account: "synthetic".into(),
                    post_id: "remote-7".into(),
                    permalink: url.into(),
                }],
            };
            let encode = || encode_social_link(&db, id, "facebook", "remote-7", Some(url));

            hide_table(&pg, "post").await;
            assert!(find_by_id(&db, id).await.is_err());
            restore_table(&pg, "post").await;
            for table in ["social_handle", "social_publication"] {
                hide_table(&pg, table).await;
                let exported = export_receipts(&db, &brand, "receipts").await;
                assert!(matches!(exported, Err(PostError::Db(_))));
                let imported = import_receipts(&db, receipt()).await;
                assert!(matches!(imported, Err(PostError::Db(_))));
                assert!(matches!(encode().await, Err(PostError::Db(_))));
                restore_table(&pg, table).await;
            }
            for table in ["brand", "person_firm_role"] {
                hide_table(&pg, table).await;
                let keys = manageable_brand_keys(&db, Role::Admin, admin).await;
                assert!(matches!(keys, Err(PostError::Db(_))));
                let cancelled = authorize_brand(&db, Role::Admin, admin, &brand).await;
                assert!(matches!(cancelled, Err(PostError::Db(_))));
                restore_table(&pg, table).await;
            }
            assert_eq!(find_by_id(&db, id).await.unwrap(), before);

            // Unrecorded handles and incomplete receipts are left out of the export.
            let exported = export_receipts(&db, &brand, "receipts").await.unwrap();
            assert_eq!(exported.social_links, receipt().social_links);
            sqlx::query("DELETE FROM social_handle WHERE brand_key=$1")
                .bind(&brand)
                .execute(pg.pool())
                .await
                .unwrap();
            let exported = export_receipts(&db, &brand, "receipts").await.unwrap();
            assert!(exported.social_links.is_empty());
            sqlx::query("UPDATE social_publication SET permalink=NULL WHERE post_id=$1")
                .bind(id)
                .execute(pg.pool())
                .await
                .unwrap();
            let exported = export_receipts(&db, &brand, "receipts").await.unwrap();
            assert!(exported.social_links.is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn only_an_owner_manages_posts_of_a_brand_no_firm_owns() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let (_, admin, _) = practice(&db, "unowned").await;
            sqlx::query(
                "INSERT INTO brand (name,brand_key) VALUES ('Unowned','synthetic-unowned')",
            )
            .execute(pg.pool())
            .await
            .unwrap();
            let mut post = source("synthetic-unowned", "unowned", "Unowned");
            post.status = "scheduled";
            post.publish_at = Utc::now() + chrono::Duration::hours(1);
            let id = import_source(&db, &post, Utc::now()).await.unwrap().post_id;
            assert!(matches!(
                cancel(&db, Role::Admin, admin, id).await,
                Err(PostError::Denied)
            ));
            let status = || async { find_by_id(&db, id).await.unwrap().unwrap().status };
            assert_eq!(status().await, "scheduled");
            cancel(&db, Role::Owner, admin, id).await.unwrap();
            assert_eq!(status().await, "cancelled");
        })
        .await;
    }

    #[tokio::test]
    async fn an_import_that_loses_a_race_reports_the_change_or_updates_the_winner() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = PostgresDb::application().await.unwrap();
            let (_, _, brand) = practice(&db, "raced-import").await;
            let now = Utc::now();
            let held = async |sql: &'static str| {
                let mut tx = pg.pool().begin().await.unwrap();
                let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query(sql)
                    .bind(&brand)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                (tx, pid)
            };
            let (winner, pid) = held(
                "INSERT INTO post (brand_key,slug,title,description,body_html,status,source_digest)
                 VALUES ($1,'raced','Winner','Synthetic','<p>Winner</p>','draft','synthetic')",
            )
            .await;
            let post = source(&brand, "raced", "Late source");
            let (late, ()) = tokio::join!(import_source(&db, &post, now), async {
                test_support::until_blocked_by(&pg, pid).await;
                winner.commit().await.unwrap();
            });
            let late = late.unwrap();
            assert_ne!(late.change, ImportChange::Created);
            let stored = find_by_brand_slug(&db, &brand, "raced")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (stored.id, stored.title.as_str()),
                (late.post_id, "Late source")
            );
            assert_eq!(slugs_for_brand(&db, &brand).await.unwrap().len(), 1);

            crate::social_handles::set(&db, &brand, "facebook", "synthetic")
                .await
                .unwrap();
            let (editor, pid) = held(
                r#"UPDATE post SET social_links='[{"provider":"x","account":"synthetic"}]'
                 WHERE brand_key=$1"#,
            )
            .await;
            let metadata = PostReceiptMetadata {
                kind: PostReceiptKind::Post,
                brand: brand.clone(),
                slug: "raced".into(),
                social_links: vec![PostReceiptLink {
                    provider: "facebook".into(),
                    account: "synthetic".into(),
                    post_id: "remote-7".into(),
                    permalink: "https://www.facebook.com/synthetic/posts/remote-7".into(),
                }],
            };
            let (imported, ()) = tokio::join!(import_receipts(&db, metadata), async {
                test_support::until_blocked_by(&pg, pid).await;
                editor.commit().await.unwrap();
            });
            let reason = imported.unwrap_err().to_string();
            assert!(reason.contains("links changed during import"));
            let links = find_by_id(&db, stored.id)
                .await
                .unwrap()
                .unwrap()
                .social_links;
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].provider, "x");
        })
        .await;
    }

    #[tokio::test]
    async fn a_tiktok_destination_waits_for_its_disclosure() {
        test_support::with_required_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let (_, admin, brand) = practice(&db, "disclosure").await;
            let tiktok = crate::social_accounts::SocialProvider::Tiktok;
            connect_account(&db, admin, &brand, tiktok, "synthetic-account").await;
            let accounts = [alias("tiktok", "synthetic-account")];
            let mut post = source(&brand, "undisclosed", "Undisclosed");
            post.accounts = &accounts;
            assert!(matches!(
                import_source(&db, &post, Utc::now()).await,
                Err(PostError::IneligibleDestination { reason, .. })
                    if reason == "declare tiktok_ai_generated: true or false"
            ));
            assert!(slugs_for_brand(&db, &brand).await.unwrap().is_empty());
        })
        .await;
    }
}
