//! Brand Post Markdown metadata and database-free checks for social publication.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SocialProvider {
    Facebook,
    Instagram,
    Threads,
    Youtube,
    Linkedin,
    X,
    Tiktok,
}

impl SocialProvider {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Facebook => "facebook",
            Self::Instagram => "instagram",
            Self::Threads => "threads",
            Self::Youtube => "youtube",
            Self::Linkedin => "linkedin",
            Self::X => "x",
            Self::Tiktok => "tiktok",
        }
    }

    /// Permissions a connection must hold to publish and reply.
    ///
    /// Instagram uses the Instagram API with Facebook Login: a Page access token
    /// on `graph.facebook.com`, so its permissions are the `instagram_*` and
    /// Page permissions Facebook Login grants, never Instagram Login's
    /// `instagram_business_*` scopes.
    #[must_use]
    pub const fn required_scopes(self) -> &'static [&'static str] {
        match self {
            Self::Facebook => &[
                "pages_show_list",
                "pages_read_engagement",
                "pages_manage_posts",
                "pages_manage_engagement",
            ],
            Self::Instagram => &[
                "pages_show_list",
                "pages_read_engagement",
                "instagram_basic",
                "instagram_content_publish",
                "instagram_manage_comments",
                "instagram_manage_messages",
            ],
            Self::Threads => &[
                "threads_basic",
                "threads_content_publish",
                "threads_manage_replies",
            ],
            Self::Linkedin => &["r_organization_admin", "w_organization_social"],
            Self::Tiktok => &[
                "video.publish",
                "video.list",
                "user.info.basic",
                "user.info.username",
            ],
            Self::X => &["tweet.read", "tweet.write", "users.read", "offline.access"],
            Self::Youtube => &[
                "https://www.googleapis.com/auth/youtube.force-ssl",
                "https://www.googleapis.com/auth/youtube.upload",
            ],
        }
    }

    /// The required permissions absent from `granted`.
    #[must_use]
    pub fn missing_scopes(self, granted: &[String]) -> Vec<&'static str> {
        self.required_scopes()
            .iter()
            .copied()
            .filter(|required| !granted.iter().any(|scope| scope == required))
            .collect()
    }

    /// What a connection's stored expiry calls for before a provider request.
    ///
    /// Facebook and Instagram hold Page tokens issued from a long-lived user
    /// token, which carry no expiry; a stored expiry on one is a short-lived
    /// token that can only be replaced by reconnecting. A Threads long-lived
    /// token is refreshed in its last week and cannot be refreshed once
    /// expired. `YouTube` and X access tokens are refreshed from their refresh tokens in
    /// its last five minutes or after it lapses.
    #[must_use]
    pub fn token_renewal(
        self,
        expires_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> TokenRenewal {
        let Some(expires_at) = expires_at else {
            return TokenRenewal::Current;
        };
        // The window before expiry in which a refresh is attempted; `None`
        // where the provider offers no refresh for this connection.
        let refresh_window = match self {
            Self::Facebook | Self::Instagram | Self::Linkedin => None,
            Self::Threads => Some(chrono::Duration::days(7)),
            Self::Youtube | Self::X | Self::Tiktok => Some(chrono::Duration::minutes(5)),
        };
        let expired = expires_at <= now;
        match refresh_window {
            None if expired => TokenRenewal::Reconnect,
            // Google refreshes from the refresh token after expiry too.
            Some(_) if expired && !matches!(self, Self::Youtube | Self::X | Self::Tiktok) => {
                TokenRenewal::Reconnect
            }
            Some(window) if expires_at <= now + window => TokenRenewal::Refresh,
            None | Some(_) => TokenRenewal::Current,
        }
    }
}

/// The token action a connection needs before a provider request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenRenewal {
    /// The stored access token is valid.
    Current,
    /// Exchange the stored credential for a fresh access token first.
    Refresh,
    /// The authorization lapsed; a Brand manager must connect the account again.
    Reconnect,
}

/// Validate text against the publisher's supported caption limits without altering it.
///
/// # Errors
/// A caption exceeds a limit for the selected provider.
pub fn validate_provider_caption(provider: SocialProvider, text: &str) -> Result<(), &'static str> {
    match provider {
        SocialProvider::Tiktok if text.encode_utf16().count() > 2200 => {
            Err("TikTok captions permit at most 2200 UTF-16 units")
        }
        SocialProvider::Tiktok if text.matches('@').count() > 30 => {
            Err("TikTok captions permit at most 30 mentions")
        }
        SocialProvider::Linkedin if text.chars().count() > 3000 => {
            Err("LinkedIn captions permit at most 3000 characters")
        }
        SocialProvider::X if !x_text_eligible(text) => {
            Err("X captions must fit the standard 280-weight text budget")
        }
        _ => Ok(()),
    }
}

/// Standard X text limits, conservatively allowing for URL shortening and composed emoji.
fn x_text_eligible(text: &str) -> bool {
    // Keep the raw text weight and reserve extra room for possible URLs. A
    // domain separator needs a following letter or digit, unlike a sentence
    // period. X's public twitter-text v3 ranges give common Latin text weight one.
    let candidates = text
        .chars()
        .zip(text.chars().skip(1))
        .filter(|(ch, next)| {
            matches!(ch, '.' | '\u{3002}' | '\u{ff0e}' | '\u{ff61}') && next.is_alphanumeric()
        })
        .count()
        .saturating_add(text.matches("http://").count())
        .saturating_add(text.matches("https://").count());
    let weight: usize = text
        .chars()
        .map(|ch| match u32::from(ch) {
            0..=4351 | 8192..=8205 | 8208..=8223 | 8242..=8247 => 1,
            _ => 2,
        })
        .sum();
    !text.trim().is_empty() && weight.saturating_add(candidates.saturating_mul(23)) <= 280
}

/// Authored metadata from a Brand's Post Markdown file.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostSourceMetadata {
    pub kind: PostReceiptKind,
    pub brand: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub status: PostSourceStatus,
    pub publish_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_asset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vertical_video: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiktok_ai_generated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub facebook_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instagram_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub youtube_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiktok_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linkedin_caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x_caption: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<PostSourceAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub social_links: Option<Vec<PostReceiptLink>>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PostSourceStatus {
    Draft,
    Scheduled,
    Published,
}

impl PostSourceStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Scheduled => "scheduled",
            Self::Published => "published",
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostSourceAccount {
    pub provider: SocialProvider,
    /// The approved account identifier, never its authorization credential.
    pub account: String,
}

/// A Post Markdown file prepared for the same Blog record API as legacy YAML.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostSourceInput {
    pub post_source: PostSourceMetadata,
    pub body_markdown: String,
}

/// Frontmatter fields that describe a Post's public provider receipts.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostReceiptMetadata {
    pub kind: PostReceiptKind,
    pub brand: String,
    pub slug: String,
    pub social_links: Vec<PostReceiptLink>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PostReceiptKind {
    Post,
}

/// One confirmed public identifier and permalink with its Brand handle.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PostReceiptLink {
    pub provider: String,
    pub account: String,
    pub post_id: String,
    pub permalink: String,
}

impl PostReceiptLink {
    /// Refuse unsafe URLs, including query parameters that can carry OAuth data.
    /// # Errors
    /// The provider, post ID or public permalink is invalid.
    pub fn validate(&self) -> Result<(), String> {
        let url = url::Url::parse(&self.permalink)
            .map_err(|_| format!("the {} permalink is invalid", self.provider))?;
        validate_publication_link(&self.provider, &self.post_id, &self.permalink)?;
        if self
            .url_account(&url)
            .is_some_and(|account| !account.eq_ignore_ascii_case(&self.account))
        {
            return Err(format!(
                "the {} permalink names a different account",
                self.provider
            ));
        }
        if self.public_id_mismatch(&url) {
            return Err(format!(
                "the {} permalink names a different post",
                self.provider
            ));
        }
        if url.fragment().is_some()
            || url.query_pairs().any(|(key, value)| {
                !matches!(
                    (self.provider.as_str(), key.as_ref()),
                    ("youtube", "v") | ("facebook", "id" | "fbid" | "story_fbid")
                ) || value.is_empty()
                    || value.len() > 128
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_:-".contains(&b))
            })
        {
            return Err(format!(
                "the {} permalink includes non-public metadata",
                self.provider
            ));
        }
        Ok(())
    }

    /// Whether the provider URL identifies this handle in its account segment.
    #[must_use]
    pub fn identifies_account(&self) -> bool {
        url::Url::parse(&self.permalink).is_ok_and(|url| {
            self.url_account(&url)
                .is_some_and(|account| account.eq_ignore_ascii_case(&self.account))
        })
    }

    fn public_id_mismatch(&self, url: &url::Url) -> bool {
        let mut path = url.path_segments().into_iter().flatten();
        let (account, route, id) = (path.next(), path.next(), path.next());
        match self.provider.as_str() {
            "youtube" => {
                let path_id = match (url.host_str(), account, route) {
                    (Some("youtu.be"), Some(id), _) | (_, Some("shorts" | "live"), Some(id)) => {
                        Some(id)
                    }
                    _ => None,
                };
                path_id.is_some_and(|id| id != self.post_id)
                    || url
                        .query_pairs()
                        .any(|(key, id)| key == "v" && id != self.post_id)
            }
            "x" if route == Some("status") => id.is_some_and(|id| id != self.post_id),
            "tiktok" if route == Some("video") => id.is_some_and(|id| id != self.post_id),
            "facebook" => {
                let path_id = id.filter(|_| matches!(route, Some("posts" | "videos")));
                let receipt_id = self.post_id.rsplit('_').next().unwrap_or_default();
                // A numeric receipt cannot be compared to Facebook's opaque pfbid.
                let mismatch = |id: &str| {
                    id.bytes().all(|byte| byte.is_ascii_digit())
                        && receipt_id.bytes().all(|byte| byte.is_ascii_digit())
                        && id != receipt_id
                };
                path_id.is_some_and(mismatch)
                    || url.query_pairs().any(|(key, id)| {
                        matches!(key.as_ref(), "story_fbid" | "fbid") && mismatch(&id)
                    })
            }
            // Instagram and Threads use public shortcodes distinct from API IDs.
            _ => false,
        }
    }

    fn url_account<'a>(&self, url: &'a url::Url) -> Option<&'a str> {
        let mut path = url.path_segments()?;
        let account = path.next()?;
        let route = path.next()?;
        let post = path.next()?;
        let route_matches = matches!(
            (self.provider.as_str(), route),
            ("facebook", "posts" | "videos")
                | ("threads", "post")
                | ("tiktok", "video")
                | ("x", "status")
        );
        (route_matches && !post.is_empty()).then(|| account.trim_start_matches('@'))
    }
}

/// The hosts each provider's permalinks live on.
const SOCIAL_LINK_HOSTS: &[(&str, &[&str])] = &[
    (
        "facebook",
        &[
            "www.facebook.com",
            "facebook.com",
            "m.facebook.com",
            "fb.watch",
        ],
    ),
    ("instagram", &["www.instagram.com", "instagram.com"]),
    (
        "threads",
        &[
            "www.threads.net",
            "threads.net",
            "www.threads.com",
            "threads.com",
        ],
    ),
    ("tiktok", &["www.tiktok.com", "tiktok.com"]),
    ("youtube", &["www.youtube.com", "youtube.com", "youtu.be"]),
    ("linkedin", &["www.linkedin.com", "linkedin.com"]),
    (
        "x",
        &["x.com", "www.x.com", "twitter.com", "www.twitter.com"],
    ),
];

/// Validate a provider receipt and its returned public URL without inventing an account handle.
///
/// # Errors
///
/// An unknown provider, unsafe receipt identity, or URL outside that provider's HTTPS hosts.
pub fn validate_publication_link(
    provider: &str,
    post_id: &str,
    permalink: &str,
) -> Result<(), String> {
    validate_provider_link(provider, Some(post_id), Some(permalink))
}

/// Validate a provider and any known receipt fields without a stored handle.
///
/// # Errors
/// An unknown provider, unsafe receipt identity, or invalid public URL.
pub fn validate_provider_link(
    provider: &str,
    post_id: Option<&str>,
    permalink: Option<&str>,
) -> Result<(), String> {
    let hosts = SOCIAL_LINK_HOSTS
        .iter()
        .find(|(name, _)| *name == provider)
        .map(|(_, hosts)| *hosts)
        .ok_or_else(|| format!("unknown social provider `{provider}`"))?;
    if let Some(post_id) = post_id {
        let safe = !post_id.is_empty()
            && post_id.len() <= 128
            && post_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'));
        if !safe {
            return Err(format!("the {provider} link has an unsafe post_id"));
        }
    }
    if let Some(permalink) = permalink {
        let rest = permalink
            .strip_prefix("https://")
            .ok_or_else(|| format!("the {provider} permalink must use https"))?;
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let safe_chars = permalink
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c));
        if !safe_chars || !hosts.contains(&host) {
            return Err(format!(
                "the {provider} permalink must be an HTTPS link on {}",
                hosts.join(", ")
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod receipt_metadata_tests {
    use super::PostReceiptLink;

    #[test]
    fn comparable_public_post_ids_must_agree_with_the_receipt() {
        // These constructed URLs exercise validation without a provider or live account.
        for (provider, post_id, domain, path, accepted) in [
            (
                "tiktok",
                "123",
                "www.tiktok.com",
                "@synthetic-fixture/video/123",
                true,
            ),
            (
                "tiktok",
                "123",
                "www.tiktok.com",
                "@synthetic-fixture/video/456",
                false,
            ),
            (
                "tiktok",
                "123",
                "www.tiktok.com",
                "@synthetic-other/video/123",
                false,
            ),
            (
                "facebook",
                "12_34",
                "www.facebook.com",
                "synthetic-fixture/posts/34",
                true,
            ),
            (
                "facebook",
                "12_34",
                "www.facebook.com",
                "synthetic-fixture/posts/56",
                false,
            ),
            (
                "instagram",
                "123",
                "www.instagram.com",
                "p/synthetic-shortcode/",
                true,
            ),
            (
                "youtube",
                "abc",
                "www.youtube.com",
                "watch?v=synthetic-other",
                false,
            ),
            (
                "youtube",
                "abc",
                "www.youtube.com",
                "watch?v=abc&v=synthetic-other",
                false,
            ),
            (
                "facebook",
                "12_34",
                "www.facebook.com",
                "synthetic-fixture/posts/34?story_fbid=56",
                false,
            ),
        ] {
            let link = PostReceiptLink {
                provider: provider.into(),
                account: "synthetic-fixture".into(),
                post_id: post_id.into(),
                permalink: format!("https://{domain}/{path}"),
            };
            assert_eq!(link.validate().is_ok(), accepted, "{provider} {path}");
        }
    }

    #[test]
    fn a_receipt_permalink_that_is_not_a_url_is_refused() {
        let link = PostReceiptLink {
            provider: "x".into(),
            account: "synthetic-fixture".into(),
            post_id: "1".into(),
            permalink: "https://".into(),
        };
        assert_eq!(link.validate().unwrap_err(), "the x permalink is invalid");
    }
}

#[cfg(test)]
mod provider_tests {
    use super::{
        validate_provider_caption, validate_provider_link, validate_publication_link,
        PostReceiptLink, SocialProvider, TokenRenewal,
    };
    use chrono::{Duration, TimeZone, Utc};

    const PROVIDERS: [(SocialProvider, &str, usize); 7] = [
        (SocialProvider::Facebook, "facebook", 4),
        (SocialProvider::Instagram, "instagram", 6),
        (SocialProvider::Threads, "threads", 3),
        (SocialProvider::Youtube, "youtube", 2),
        (SocialProvider::Linkedin, "linkedin", 2),
        (SocialProvider::X, "x", 4),
        (SocialProvider::Tiktok, "tiktok", 4),
    ];

    #[test]
    fn every_provider_names_itself_and_reports_the_scopes_a_grant_lacks() {
        for (provider, name, scopes) in PROVIDERS {
            assert_eq!(provider.as_str(), name);
            assert_eq!(serde_json::to_value(provider).unwrap(), name);
            assert_eq!(provider.required_scopes().len(), scopes, "{name}");
            assert_eq!(provider.missing_scopes(&[]), provider.required_scopes());
            let granted: Vec<String> = provider.required_scopes()[1..]
                .iter()
                .map(ToString::to_string)
                .collect();
            assert_eq!(
                provider.missing_scopes(&granted),
                [provider.required_scopes()[0]]
            );
        }
    }

    #[test]
    fn token_renewal_follows_each_providers_refresh_window() {
        let now = Utc.with_ymd_and_hms(2026, 11, 2, 12, 0, 0).unwrap();
        for (provider, _, _) in PROVIDERS {
            assert_eq!(provider.token_renewal(None, now), TokenRenewal::Current);
            let far = Some(now + Duration::days(30));
            assert_eq!(provider.token_renewal(far, now), TokenRenewal::Current);
        }
        let lapsed = Some(now - Duration::seconds(1));
        let soon = Some(now + Duration::minutes(4));
        for provider in [
            SocialProvider::Facebook,
            SocialProvider::Instagram,
            SocialProvider::Linkedin,
        ] {
            assert_eq!(provider.token_renewal(lapsed, now), TokenRenewal::Reconnect);
            assert_eq!(provider.token_renewal(soon, now), TokenRenewal::Current);
        }
        for provider in [
            SocialProvider::Youtube,
            SocialProvider::X,
            SocialProvider::Tiktok,
        ] {
            assert_eq!(provider.token_renewal(lapsed, now), TokenRenewal::Refresh);
            assert_eq!(provider.token_renewal(soon, now), TokenRenewal::Refresh);
            let hour = Some(now + Duration::hours(1));
            assert_eq!(provider.token_renewal(hour, now), TokenRenewal::Current);
        }
        let threads = SocialProvider::Threads;
        assert_eq!(threads.token_renewal(lapsed, now), TokenRenewal::Reconnect);
        let last_week = Some(now + Duration::days(6));
        assert_eq!(threads.token_renewal(last_week, now), TokenRenewal::Refresh);
    }

    #[test]
    fn captions_are_held_to_each_providers_published_limit() {
        let ok = |provider, text: &str| validate_provider_caption(provider, text);
        assert_eq!(ok(SocialProvider::Tiktok, &"a".repeat(2200)), Ok(()));
        assert!(ok(SocialProvider::Tiktok, &"a".repeat(2201))
            .unwrap_err()
            .contains("2200 UTF-16"));
        assert!(ok(SocialProvider::Tiktok, &"@a ".repeat(31))
            .unwrap_err()
            .contains("30 mentions"));
        assert_eq!(ok(SocialProvider::Linkedin, &"a".repeat(3000)), Ok(()));
        assert!(ok(SocialProvider::Linkedin, &"a".repeat(3001))
            .unwrap_err()
            .contains("3000 characters"));
        assert_eq!(ok(SocialProvider::Facebook, &"a".repeat(5000)), Ok(()));
        assert_eq!(ok(SocialProvider::X, &"a".repeat(280)), Ok(()));
        for refused in [
            "a".repeat(281),
            " ".into(),
            "\u{6cd5}".repeat(141),
            format!("{} example.com", "a".repeat(250)),
            format!("{} https://example", "a".repeat(250)),
        ] {
            assert!(ok(SocialProvider::X, &refused)
                .unwrap_err()
                .contains("280-weight"));
        }
        assert_eq!(
            ok(SocialProvider::X, &format!("{}. Done", "a".repeat(250))),
            Ok(())
        );
    }

    fn link(provider: &str, account: &str, post_id: &str, permalink: &str) -> PostReceiptLink {
        PostReceiptLink {
            provider: provider.into(),
            account: account.into(),
            post_id: post_id.into(),
            permalink: permalink.into(),
        }
    }

    #[test]
    fn receipt_links_name_their_account_post_and_only_public_parameters() {
        let x = link("x", "Example", "123", "https://x.com/example/status/123");
        assert_eq!(x.validate(), Ok(()));
        assert!(x.identifies_account());
        let other = link("x", "example", "123", "https://x.com/another/status/123");
        assert_eq!(
            other.validate().unwrap_err(),
            "the x permalink names a different account"
        );
        assert!(!other.identifies_account());
        let wrong_post = link("x", "example", "123", "https://x.com/example/status/456");
        assert_eq!(
            wrong_post.validate().unwrap_err(),
            "the x permalink names a different post"
        );
        let profile = link("x", "example", "123", "https://x.com/example");
        assert_eq!(profile.validate(), Ok(()));
        assert!(!profile.identifies_account());
        assert!(!link("x", "example", "123", "not a url").identifies_account());
        for (permalink, accepted) in [
            ("https://youtu.be/abc", true),
            ("https://youtu.be/xyz", false),
            ("https://www.youtube.com/shorts/abc", true),
            ("https://www.youtube.com/live/xyz", false),
            ("https://www.youtube.com/watch?v=abc", true),
        ] {
            let youtube = link("youtube", "example", "abc", permalink);
            assert_eq!(youtube.validate().is_ok(), accepted, "{permalink}");
        }
        for (permalink, accepted) in [
            ("https://www.facebook.com/example/videos/34", true),
            ("https://www.facebook.com/example/posts/pfbid0abc", true),
            (
                "https://www.facebook.com/permalink.php?story_fbid=34&id=12",
                true,
            ),
            ("https://www.facebook.com/permalink.php?fbid=56", false),
            ("https://www.facebook.com/example/posts/34?ref=share", false),
            ("https://www.facebook.com/example/posts/34?id=", false),
            ("https://www.facebook.com/example/posts/34#comments", false),
        ] {
            let facebook = link("facebook", "example", "12_34", permalink);
            assert_eq!(facebook.validate().is_ok(), accepted, "{permalink}");
        }
        let threads = link(
            "threads",
            "example",
            "9",
            "https://www.threads.net/@example/post/Cshort",
        );
        assert_eq!(threads.validate(), Ok(()));
        assert!(threads.identifies_account());
    }

    #[test]
    fn provider_links_refuse_unknown_providers_unsafe_ids_and_foreign_hosts() {
        assert_eq!(validate_provider_link("linkedin", None, None), Ok(()));
        assert_eq!(
            validate_provider_link("myspace", None, None).unwrap_err(),
            "unknown social provider `myspace`"
        );
        for post_id in ["", "a b", &"9".repeat(129)] {
            assert_eq!(
                validate_provider_link("x", Some(post_id), None).unwrap_err(),
                "the x link has an unsafe post_id"
            );
        }
        assert_eq!(
            validate_publication_link("x", "1", "http://x.com/example/status/1").unwrap_err(),
            "the x permalink must use https"
        );
        for permalink in [
            "https://x.example.com/a/status/1",
            "https://x.com/a b/status/1",
        ] {
            assert!(validate_publication_link("x", "1", permalink)
                .unwrap_err()
                .starts_with("the x permalink must be an HTTPS link on x.com, www.x.com"));
        }
        let invalid = link("x", "example", "1", "https://x.com:port/example/status/1");
        assert!(invalid.validate().is_err());
    }
}
