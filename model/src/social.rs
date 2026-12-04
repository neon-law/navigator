//! Database-free checks for Brand social providers and publication receipts.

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
