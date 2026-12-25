//! Authenticated Brand Post Markdown authoring, publication, and provider links.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use model::social::{
    validate_publication_link, PostReceiptMetadata, PostSourceInput, SocialProvider, TokenRenewal,
};
use reqwest::Method;
use serde_json::{json, Value};

#[derive(Subcommand)]
pub enum BlogCmd {
    /// Record a Post from Markdown, or record already-published copy from YAML.
    Record { file: std::path::PathBuf },
    /// Check stored destinations and server configuration without uploading or sending.
    Preflight {
        brand: String,
        slug: String,
        /// Requested providers, separated by commas (only these destinations are checked).
        #[arg(long, value_delimiter = ',', required = true, num_args = 1..)]
        providers: Vec<String>,
    },
    /// Publish or schedule a Post from a YAML file.
    Publish { file: std::path::PathBuf },
    /// Read the Post and its provider publication receipts.
    Status { brand: String, slug: String },
    /// Write confirmed receipt fields for review as Post frontmatter YAML.
    ExportReceipts { brand: String, slug: String },
    /// Apply reviewed Post receipt frontmatter without scheduling delivery.
    ImportReceipts { file: std::path::PathBuf },
    /// Record the public handle a Brand holds on a social provider.
    Handle {
        /// The registered Brand key, e.g. `neon`.
        brand: String,
        /// `facebook`, `instagram`, `threads`, `youtube`, `linkedin`, `x`, or `tiktok`.
        provider: String,
        /// The provider's own public name, without the leading `@`.
        handle: String,
    },
    /// Encode a Post's link to a provider after the fact.
    Link {
        brand: String,
        /// The Post's slug.
        slug: String,
        provider: String,
        /// The public provider post URL.
        url: String,
    },
}

/// Run a Brand Post command with the existing authenticated site session.
///
/// `binary` names the invoking command for errors from a compatibility alias.
pub async fn run_as(binary: &str, host: Option<&str>, action: BlogCmd) -> ExitCode {
    match action {
        BlogCmd::Preflight {
            brand,
            slug,
            providers,
        } => run_preflight(binary, host, &brand, &slug, &providers).await,
        BlogCmd::Record { file } => run_source(binary, host, &file, "/app/api/blog/record").await,
        BlogCmd::Publish { file } => run_source(binary, host, &file, "/app/api/blog").await,
        BlogCmd::Status { brand, slug } => run_status(binary, host, &brand, &slug).await,
        BlogCmd::ExportReceipts { brand, slug } => {
            export_receipts(binary, host, &brand, &slug).await
        }
        BlogCmd::ImportReceipts { file } => import_receipts(binary, host, &file).await,
        BlogCmd::Handle {
            brand,
            provider,
            handle,
        } => run_handle(binary, host, &brand, &provider, &handle).await,
        BlogCmd::Link {
            brand,
            slug,
            provider,
            url,
        } => run_link(binary, host, &brand, &slug, &provider, &url).await,
    }
}

async fn send(
    base: &str,
    token: &str,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let route = format!("{method} {path}");
    let read_only = method == Method::GET;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut request = client
        .request(method, format!("{base}{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = crate::remote::send(request)
        .await
        .with_context(|| format!("contact Navigator blog API: {route}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .context("read Navigator blog response")?;
    if read_only && matches!(status.as_u16(), 502..=504) {
        bail!("{route} returned HTTP {status}; retry the read in a few seconds");
    }
    if !status.is_success() {
        let message = serde_json::from_slice::<Value>(&bytes).map_or_else(
            |_| {
                String::from_utf8_lossy(&bytes)
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(300)
                    .collect::<String>()
            },
            |body| body.to_string(),
        );
        bail!("{route} returned HTTP {status}: {message}");
    }
    serde_json::from_slice(&bytes).with_context(|| format!("decode JSON from {route}"))
}

async fn request(
    host: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let (base, token) = crate::remote::resolve(host)?;
    send(&base, &token, method, path, body).await
}

fn report(binary: &str, result: Result<Value>) -> ExitCode {
    match result.and_then(|value| serde_json::to_string(&value).context("encode blog JSON")) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{binary}: blog: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[derive(serde::Deserialize)]
struct PreflightAccount {
    brand_key: String,
    provider: SocialProvider,
    provider_account_id: String,
    display_name: Option<String>,
    scopes: Vec<String>,
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
    status: String,
}

fn preflight(
    base: &str,
    brand: &str,
    providers: &[String],
    status: &Value,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(Value, bool)> {
    if providers.is_empty() {
        bail!("choose at least one provider");
    }
    let accounts: Vec<PreflightAccount> = serde_json::from_value(status["accounts"].clone())
        .context("decode Social Accounts from status")?;
    let mut blockers = Vec::new();
    let mut destinations = Vec::new();
    let mut account_ids = std::collections::BTreeMap::new();
    if status["publisher_configured"] != true {
        blockers.push("Configure the durable social publisher; deploy the preflight-capable release if configuration is absent from status.".to_string());
    }
    if let Some(post) = status.get("post").filter(|value| !value.is_null()) {
        let due = post["publish_at"]
            .as_str()
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .is_some_and(|at| at <= now);
        if post["status"] == "published" || (post["status"] == "scheduled" && due) {
            blockers.push("This Post is already public or due; reconcile its existing receipts before sending again.".into());
        }
    }
    for name in providers {
        let provider: SocialProvider = serde_json::from_value(json!(name))
            .with_context(|| format!("unknown social provider `{name}`"))?;
        if destinations
            .iter()
            .any(|destination: &Value| destination["provider"] == *name)
        {
            bail!("each provider may appear only once");
        }
        if status["connection_setup"][name] != true {
            blockers.push(format!("{name}: configure provider OAuth and its callback on this deployment; inspect the account onboarding guide."));
        }
        let connected = accounts
            .iter()
            .filter(|account| {
                account.brand_key == brand
                    && account.provider == provider
                    && account.status == "connected"
            })
            .collect::<Vec<_>>();
        let mut destination = json!({"provider":name});
        if let [account] = connected.as_slice() {
            destination["account_id"] = json!(account.provider_account_id);
            destination["display_name"] = json!(account.display_name);
            let missing = provider.missing_scopes(&account.scopes);
            if !missing.is_empty() {
                blockers.push(format!(
                    "{name}: reconnect with missing permissions: {}",
                    missing.join(", ")
                ));
            }
            if provider.token_renewal(account.expires_at, now) == TokenRenewal::Reconnect {
                blockers.push(format!(
                    "{name}: authorization expired; reconnect this Brand's account."
                ));
            }
            account_ids.insert(name, &account.provider_account_id);
        } else {
            blockers.push(format!(
                "{name}: connect exactly one account belonging to this Brand in Navigator."
            ));
        }
        destinations.push(destination);
    }
    let ready = blockers.is_empty();
    Ok((
        json!({
            "brand":brand,"ready_to_prepare":ready,"blockers":blockers,
            "setup_url":format!("{base}/app/admin/brands/{}/edit", segment(brand)),
            "destinations":destinations,"account_ids":account_ids,
            "verification":"Stored connections and configuration only. Verify destination identities before approval; media, consent revocation, provider approval and delivery are checked when publishing."
        }),
        ready,
    ))
}

async fn run_preflight(
    binary: &str,
    host: Option<&str>,
    brand: &str,
    slug: &str,
    providers: &[String],
) -> ExitCode {
    let result = async {
        let (base, token) = crate::remote::resolve(host)?;
        let status = send(
            &base,
            &token,
            Method::GET,
            &format!("/app/api/blog/{}/{}", segment(brand), segment(slug)),
            None,
        )
        .await?;
        preflight(&base, brand, providers, &status, chrono::Utc::now())
    }
    .await;
    match result {
        Ok((value, ready)) => {
            println!("{value}");
            crate::commands::passed(ready)
        }
        Err(error) => report(binary, Err(error)),
    }
}

async fn run_source(binary: &str, host: Option<&str>, file: &Path, path: &str) -> ExitCode {
    report(
        binary,
        async {
            let source = crate::files::read_to_string(file)?;
            let body = if path == "/app/api/blog/record"
                && file.extension().is_some_and(|extension| extension == "md")
            {
                serde_json::to_value(read_post_source(&source)?).context("encode Post source")?
            } else {
                serde_yaml::from_str(&source).context("parse Post YAML")?
            };
            request(host, Method::POST, path, Some(body)).await
        }
        .await,
    )
}

async fn run_status(binary: &str, host: Option<&str>, brand: &str, slug: &str) -> ExitCode {
    report(
        binary,
        request(
            host,
            Method::GET,
            &format!("/app/api/blog/{}/{}", segment(brand), segment(slug)),
            None,
        )
        .await,
    )
}

async fn export_receipts(binary: &str, host: Option<&str>, brand: &str, slug: &str) -> ExitCode {
    let result = async {
        let path = format!(
            "/app/api/blog/{}/{}?receipt_metadata=true",
            segment(brand),
            segment(slug)
        );
        let fields = request(host, Method::GET, &path, None).await?;
        let metadata: PostReceiptMetadata =
            serde_json::from_value(fields).context("decode Post receipt metadata")?;
        anyhow::ensure!(
            metadata.brand == brand && metadata.slug == slug,
            "receipt metadata selects a different Post"
        );
        serde_yaml::to_string(&metadata).context("encode Post receipt metadata")
    }
    .await;
    match result {
        Ok(yaml) => {
            print!("{yaml}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{binary}: blog: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn read_post_source(source: &str) -> Result<PostSourceInput> {
    let Some((frontmatter, body)) = rules::frontmatter::split(source) else {
        bail!("the Post Markdown must have YAML frontmatter");
    };
    let post_source = serde_yaml::from_str(frontmatter).context("parse Post frontmatter")?;
    Ok(PostSourceInput {
        post_source,
        body_markdown: body.trim_start_matches(['\n', '\r']).into(),
    })
}

fn read_receipt_metadata(source: &str) -> Result<PostReceiptMetadata> {
    let Some((frontmatter, _)) = rules::frontmatter::split(source) else {
        bail!("the Post Markdown must have YAML frontmatter");
    };
    let frontmatter: serde_yaml::Mapping =
        serde_yaml::from_str(frontmatter).context("parse Post frontmatter")?;
    let mut fields = serde_yaml::Mapping::new();
    for name in ["kind", "brand", "slug", "social_links"] {
        let key = serde_yaml::Value::String(name.into());
        let value = frontmatter
            .get(&key)
            .with_context(|| format!("the Post frontmatter is missing {name}"))?;
        fields.insert(key, value.clone());
    }
    serde_yaml::from_value(serde_yaml::Value::Mapping(fields))
        .context("parse Post receipt metadata")
}

async fn import_receipts(binary: &str, host: Option<&str>, file: &Path) -> ExitCode {
    report(
        binary,
        async {
            let source = crate::files::read_to_string(file)?;
            let metadata = read_receipt_metadata(&source)?;
            let body = serde_json::to_value(&metadata).context("encode Post receipt metadata")?;
            request(host, Method::POST, "/app/api/blog/record", Some(body)).await
        }
        .await,
    )
}

async fn run_handle(
    binary: &str,
    host: Option<&str>,
    brand: &str,
    provider: &str,
    handle: &str,
) -> ExitCode {
    report(
        binary,
        request(
            host,
            Method::PUT,
            &format!(
                "/app/api/blog/{}/handles/{}",
                segment(brand),
                segment(provider)
            ),
            Some(json!({"handle":handle})),
        )
        .await,
    )
}

fn link_body(provider: &str, permalink: &str) -> Result<Value> {
    let mut url = url::Url::parse(permalink).context("parse provider URL")?;
    let markers: &[&str] = match provider {
        "facebook" => &["/reel/", "/videos/", "/posts/"],
        "instagram" => &["/reel/", "/p/"],
        "threads" => &["/post/"],
        "tiktok" => &["/video/"],
        "youtube" => &["/shorts/", "/watch"],
        "x" => &["/status/"],
        "linkedin" => &["/posts/", "/feed/update/"],
        _ => bail!("unknown social provider `{provider}`"),
    };
    if !markers.iter().any(|marker| url.path().contains(marker)) {
        bail!("provide a public post permalink, rather than a profile or insights URL");
    }
    let video_id = (provider == "youtube")
        .then(|| {
            url.query_pairs()
                .find(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned())
        })
        .flatten();
    url.set_query(None);
    url.set_fragment(None);
    if let Some(id) = &video_id {
        url.query_pairs_mut().append_pair("v", id);
    }
    let post_id = video_id
        .or_else(|| {
            url.path_segments()
                .into_iter()
                .flatten()
                .rfind(|part| !part.is_empty())
                .map(str::to_string)
        })
        .context("provider URL has no post identifier")?;
    validate_publication_link(provider, &post_id, url.as_str()).map_err(anyhow::Error::msg)?;
    Ok(json!({"post_id":post_id,"permalink":url.as_str()}))
}

async fn run_link(
    binary: &str,
    host: Option<&str>,
    brand: &str,
    slug: &str,
    provider: &str,
    permalink: &str,
) -> ExitCode {
    report(
        binary,
        async {
            request(
                host,
                Method::PUT,
                &format!(
                    "/app/api/blog/{}/{}/links/{}",
                    segment(brand),
                    segment(slug),
                    segment(provider)
                ),
                Some(link_body(provider, permalink)?),
            )
            .await
        }
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{bearer_token, body_json, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn preflight_status() -> Value {
        json!({"accounts":[],"post":null,"publications":[],
            "publisher_configured":true,"connection_setup":{"facebook":true,"instagram":true,"tiktok":true}})
    }

    fn account(provider: &str) -> Value {
        let provider_kind: SocialProvider = serde_json::from_value(json!(provider)).unwrap();
        json!({"brand_key":"vesta","provider":provider,"provider_account_id":"synthetic-account",
            "display_name":"Sample Brand","status":"connected","scopes":provider_kind.required_scopes(),
            "expires_at":null})
    }

    #[test]
    fn receipt_import_reads_only_reviewed_frontmatter_fields() {
        let source = r"---
kind: post
brand: neon
slug: synthetic
title: Synthetic Post
social_links:
- provider: instagram
  account: synthetic
  post_id: media_17
  permalink: https://www.instagram.com/p/example/
---

Body text stays out of the request.
";
        let metadata = super::read_receipt_metadata(source).unwrap();
        let body = serde_json::to_value(metadata).unwrap();
        assert_eq!(
            body,
            json!({
                "kind":"post",
                "brand":"neon",
                "slug":"synthetic",
                "social_links":[{
                    "provider":"instagram","account":"synthetic","post_id":"media_17",
                    "permalink":"https://www.instagram.com/p/example/"
                }]
            })
        );
        assert!(
            super::read_receipt_metadata(&source.replace("kind: post", "kind: event")).is_err()
        );
        assert!(super::read_receipt_metadata(
            &source.replace("post_id: media_17", "access_token: unexpected")
        )
        .is_err());
    }

    #[tokio::test]
    async fn record_submits_markdown_with_typed_post_frontmatter_and_no_delivery() {
        let server = MockServer::start().await;
        let host = server.uri();
        let _login = crate::projects::test_login::signed_in(&host).await;
        let dir = tempfile::tempdir().unwrap();
        let post = dir.path().join("post.md");
        let markdown = "\
---
kind: post
brand: vesta
slug: example
title: Example
\
description: Synthetic copy
status: draft
publish_at: 2030-10-19T09:00:00-05:00
\
video_asset: img/vesta/example.mp4
vertical_video: true
---

Post **body**.
";
        std::fs::write(&post, markdown).unwrap();
        Mock::given(method("POST"))
            .and(path("/app/api/blog/record"))
            .and(bearer_token("test-token"))
            .and(body_json(json!({
                "post_source": {
                    "kind":"post", "brand":"vesta", "slug":"example", "title":"Example",
                    "description":"Synthetic copy", "status":"draft",
                    "publish_at":"2030-10-19T14:00:00Z",
                    "video_asset":"img/vesta/example.mp4", "vertical_video":true,
                },
                "body_markdown":"Post **body**.\n"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status":"draft"})))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            run_as(
                "navigator",
                Some(&host),
                BlogCmd::Record { file: post.clone() },
            )
            .await,
            ExitCode::SUCCESS
        );
        for invalid in [
            "An article without a frontmatter block.".into(),
            markdown.replace("kind: post", "kind: event"),
            markdown.replace("vertical_video: true", "vertical_video: not-a-boolean"),
            markdown.replace("vertical_video: true", "provider_token: unexpected"),
        ] {
            std::fs::write(&post, invalid).unwrap();
            assert_eq!(
                run_as(
                    "navigator",
                    Some(&host),
                    BlogCmd::Record { file: post.clone() }
                )
                .await,
                ExitCode::FAILURE
            );
        }
    }

    #[test]
    fn preflight_missing_connections_reports_setup_without_sending() {
        let (value, ready) = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into(), "instagram".into(), "tiktok".into()],
            &preflight_status(),
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(!ready);
        assert_eq!(value["blockers"].as_array().unwrap().len(), 3);
        assert_eq!(
            value["setup_url"],
            "https://publisher.example/app/admin/brands/vesta/edit"
        );
        assert_eq!(value["account_ids"], json!({}));
    }

    #[test]
    fn preflight_checks_only_requested_brand_and_destinations() {
        let mut status = preflight_status();
        status["accounts"] = json!([account("facebook")]);
        let (value, ready) = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into()],
            &status,
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(ready);
        assert_eq!(
            value["account_ids"],
            json!({"facebook":"synthetic-account"})
        );
        status["accounts"][0]["brand_key"] = json!("neon");
        assert!(
            !preflight(
                "https://publisher.example",
                "vesta",
                &["facebook".into()],
                &status,
                chrono::Utc::now()
            )
            .unwrap()
            .1
        );
    }

    #[test]
    fn preflight_blocks_missing_permissions_expiry_duplicates_and_old_server() {
        let mut status = preflight_status();
        status["accounts"] = json!([account("facebook")]);
        status["accounts"][0]["scopes"] = json!([]);
        status["accounts"][0]["expires_at"] = json!("2020-01-01T00:00:00Z");
        let (value, ready) = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into()],
            &status,
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(!ready);
        assert_eq!(value["blockers"].as_array().unwrap().len(), 2);
        assert!(preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into(), "facebook".into()],
            &status,
            chrono::Utc::now()
        )
        .is_err());
        assert!(preflight(
            "https://publisher.example",
            "vesta",
            &["unknown".into()],
            &status,
            chrono::Utc::now()
        )
        .is_err());
        let (_, ready) = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into()],
            &json!({"accounts":[account("facebook")]}),
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(!ready);
    }

    #[test]
    fn preflight_refuses_due_posts_even_with_connected_destinations() {
        let mut status = preflight_status();
        status["accounts"] = json!([account("facebook")]);
        status["post"] = json!({"status":"scheduled","publish_at":"2020-01-01T00:00:00Z"});
        assert!(
            !preflight(
                "https://publisher.example",
                "vesta",
                &["facebook".into()],
                &status,
                chrono::Utc::now()
            )
            .unwrap()
            .1
        );
    }

    #[test]
    fn preflight_revoked_accounts_block_but_refreshable_tokens_can_proceed() {
        let mut status = preflight_status();
        status["accounts"] = json!([account("tiktok")]);
        status["accounts"][0]["expires_at"] = json!("2020-01-01T00:00:00Z");
        assert!(
            preflight(
                "https://publisher.example",
                "vesta",
                &["tiktok".into()],
                &status,
                chrono::Utc::now()
            )
            .unwrap()
            .1
        );
        status["accounts"][0]["status"] = json!("revoked");
        assert!(
            !preflight(
                "https://publisher.example",
                "vesta",
                &["tiktok".into()],
                &status,
                chrono::Utc::now()
            )
            .unwrap()
            .1
        );
    }

    #[test]
    fn preflight_parses_explicit_provider_selection() {
        let cli = crate::navigator_command()
            .try_get_matches_from([
                "navigator",
                "site",
                "blog",
                "preflight",
                "vesta",
                "example",
                "--providers",
                "facebook,instagram,tiktok",
                "--host",
                "https://publisher.example",
            ])
            .unwrap();
        let preflight = cli
            .subcommand_matches("site")
            .unwrap()
            .subcommand_matches("blog")
            .unwrap()
            .subcommand_matches("preflight")
            .unwrap();
        assert_eq!(
            preflight.get_many::<String>("providers").unwrap().count(),
            3
        );
    }

    #[test]
    fn publication_needs_only_a_source_file_and_site_selection() {
        let cli = crate::navigator_command()
            .try_get_matches_from([
                "navigator",
                "site",
                "blog",
                "publish",
                "post.yaml",
                "--host",
                "https://publisher.example",
            ])
            .unwrap();
        let blog = cli
            .subcommand_matches("site")
            .unwrap()
            .subcommand_matches("blog")
            .unwrap();
        assert_eq!(
            blog.get_one::<String>("host").unwrap(),
            "https://publisher.example"
        );
        assert_eq!(blog.subcommand_name(), Some("publish"));
    }

    #[test]
    fn provider_links_drop_tracking_and_reject_wrong_hosts() {
        assert_eq!(
            link_body(
                "instagram",
                "https://www.instagram.com/reel/example/?utm_source=share"
            )
            .unwrap(),
            json!({"post_id":"example","permalink":"https://www.instagram.com/reel/example/"})
        );
        assert!(link_body("tiktok", "https://example.com/video/123").is_err());
        assert!(link_body("threads", "http://www.threads.com/@example/post/123").is_err());
        assert!(link_body("instagram", "https://www.instagram.com/example/").is_err());
        assert!(link_body("facebook", "https://business.facebook.com/latest/insights/").is_err());
    }

    #[tokio::test]
    async fn publication_uses_site_bearer_and_reports_provider_receipts() {
        let server = MockServer::start().await;
        let payload = json!({"brand":"vesta","slug":"example","providers":["threads"]});
        Mock::given(method("POST"))
            .and(path("/app/api/blog"))
            .and(bearer_token("test-session"))
            .and(body_json(&payload))
            .respond_with(ResponseTemplate::new(202).set_body_json(json!({"outcome":"queued"})))
            .expect(1)
            .mount(&server)
            .await;
        let result = send(
            &server.uri(),
            "test-session",
            Method::POST,
            "/app/api/blog",
            Some(payload),
        )
        .await
        .unwrap();
        assert_eq!(result["outcome"], "queued");
    }

    #[tokio::test]
    async fn missing_account_is_an_error_not_publication_success() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(422)
                    .set_body_json(json!({"error":"instagram requires a connected account"})),
            )
            .mount(&server)
            .await;
        let error = send(
            &server.uri(),
            "test-session",
            Method::POST,
            "/app/api/blog",
            Some(json!({})),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("connected account"));
    }

    #[test]
    fn provider_links_keep_only_the_youtube_video_parameter() {
        assert_eq!(
            link_body(
                "youtube",
                "https://www.youtube.com/watch?t=42&v=abc_123&si=tracking#comments"
            )
            .unwrap(),
            json!({"post_id":"abc_123","permalink":"https://www.youtube.com/watch?v=abc_123"})
        );
        assert_eq!(
            link_body(
                "youtube",
                "https://www.youtube.com/shorts/short-1?feature=share"
            )
            .unwrap(),
            json!({"post_id":"short-1","permalink":"https://www.youtube.com/shorts/short-1"})
        );
    }

    #[test]
    fn provider_links_take_the_last_path_segment_as_the_post_identifier() {
        for (provider, permalink, post_id) in [
            (
                "x",
                "https://x.com/example/status/1234567890?s=20",
                "1234567890",
            ),
            (
                "linkedin",
                "https://www.linkedin.com/feed/update/urn:li:activity:42/",
                "urn:li:activity:42",
            ),
            ("facebook", "https://www.facebook.com/reel/987/", "987"),
            (
                "threads",
                "https://www.threads.com/@example/post/C0de",
                "C0de",
            ),
            ("tiktok", "https://www.tiktok.com/@example/video/555", "555"),
        ] {
            let body = link_body(provider, permalink).unwrap();
            assert_eq!(body["post_id"], post_id, "{provider}");
            assert!(
                !body["permalink"].as_str().unwrap().contains('?'),
                "{provider} keeps no query string"
            );
        }
    }

    #[test]
    fn provider_links_refuse_unknown_providers_and_unparseable_urls() {
        let unknown = link_body("myspace", "https://myspace.com/posts/1").unwrap_err();
        assert!(unknown.to_string().contains("unknown social provider"));
        let unparsed = link_body("x", "not a url").unwrap_err();
        assert!(unparsed.to_string().contains("parse provider URL"));
    }

    #[test]
    fn preflight_requires_a_provider_and_decodable_accounts() {
        let none = preflight(
            "https://publisher.example",
            "vesta",
            &[],
            &preflight_status(),
            chrono::Utc::now(),
        )
        .unwrap_err();
        assert!(none.to_string().contains("at least one provider"));
        let undecodable = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into()],
            &json!({"accounts":"nope"}),
            chrono::Utc::now(),
        )
        .unwrap_err();
        assert!(undecodable.to_string().contains("decode Social Accounts"));
    }

    #[test]
    fn preflight_blocks_published_posts_and_unconfigured_providers_but_not_future_schedules() {
        let mut status = preflight_status();
        status["accounts"] = json!([account("facebook")]);
        status["post"] = json!({"status":"scheduled","publish_at":"2999-01-01T00:00:00Z"});
        let (_, ready) = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into()],
            &status,
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(ready, "a schedule in the future is not yet public");

        status["post"] = json!({"status":"published"});
        let (value, ready) = preflight(
            "https://publisher.example",
            "vesta",
            &["facebook".into()],
            &status,
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(!ready);
        assert!(value["blockers"][0]
            .as_str()
            .unwrap()
            .contains("already public"));

        status["post"] = Value::Null;
        status["connection_setup"]["facebook"] = json!(false);
        let (value, ready) = preflight(
            "https://publisher.example",
            "vesta brand",
            &["facebook".into()],
            &status,
            chrono::Utc::now(),
        )
        .unwrap();
        assert!(!ready);
        assert!(value["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b.as_str().unwrap().contains("configure provider OAuth")));
        assert_eq!(
            value["setup_url"], "https://publisher.example/app/admin/brands/vesta+brand/edit",
            "the Brand key is encoded into the setup path"
        );
    }

    #[test]
    fn path_segments_are_form_encoded() {
        assert_eq!(segment("a b/c&d"), "a+b%2Fc%26d");
        assert_eq!(segment("plain-slug"), "plain-slug");
    }

    #[test]
    fn report_maps_results_to_exit_codes() {
        assert_eq!(
            report("navigator", Ok(json!({"outcome":"queued"}))),
            ExitCode::SUCCESS
        );
        assert_eq!(
            report("navigator", Err(anyhow::anyhow!("refused"))),
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_source_file_that_cannot_be_read_or_parsed_fails_before_any_request() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.yaml");
        assert_eq!(
            run_as("navigator", None, BlogCmd::Publish { file: missing }).await,
            ExitCode::FAILURE
        );
        let invalid = dir.path().join("invalid.yaml");
        std::fs::write(&invalid, "brand: [unterminated").unwrap();
        assert_eq!(
            run_as("navigator", None, BlogCmd::Record { file: invalid }).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn an_invalid_permalink_fails_before_any_request() {
        assert_eq!(
            run_link(
                "navigator",
                None,
                "vesta",
                "example",
                "instagram",
                "https://www.instagram.com/example/"
            )
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_non_json_error_body_reports_its_first_line_truncated() {
        let server = MockServer::start().await;
        let long_line = "x".repeat(400);
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(500).set_body_string(format!("{long_line}\nsecond line")),
            )
            .mount(&server)
            .await;
        let error = send(
            &server.uri(),
            "test-session",
            Method::GET,
            "/app/api/blog/x/y",
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("GET /app/api/blog/x/y returned HTTP 500"),
            "{error}"
        );
        assert!(error.contains(&"x".repeat(300)), "{error}");
        assert!(!error.contains(&"x".repeat(301)), "{error}");
        assert!(!error.contains("second line"), "{error}");
    }

    #[tokio::test]
    async fn a_successful_non_json_body_is_a_decode_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>ok</html>"))
            .mount(&server)
            .await;
        let error = send(
            &server.uri(),
            "test-session",
            Method::GET,
            "/app/api/blog/x/y",
            None,
        )
        .await
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("decode JSON from GET /app/api/blog/x/y"));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one table of verbs; splitting it scatters the cases
    async fn every_blog_command_sends_its_route_with_the_stored_site_session() {
        let server = MockServer::start().await;
        let host = server.uri();
        let _login = crate::projects::test_login::signed_in(&host).await;
        let dir = tempfile::tempdir().unwrap();
        let receipts = json!({"kind":"post","brand":"vesta","slug":"example","social_links":[]});
        for (verb, route) in [
            ("GET", "/app/api/blog/vesta/example"),
            ("POST", "/app/api/blog"),
            ("POST", "/app/api/blog/record"),
            ("PUT", "/app/api/blog/vesta/handles/threads"),
            ("PUT", "/app/api/blog/vesta/example/links/threads"),
        ] {
            Mock::given(method(verb))
                .and(path(route))
                .and(bearer_token("test-token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "accounts":[],"publisher_configured":true,"connection_setup":{},
                    "kind":"post","brand":"vesta","slug":"example","social_links":[]
                })))
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/app/api/blog/vesta/example"))
            .and(wiremock::matchers::query_param("receipt_metadata", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&receipts))
            .with_priority(1)
            .mount(&server)
            .await;
        let host = Some(host.as_str());
        let post = dir.path().join("post.yaml");
        std::fs::write(&post, "brand: vesta\nslug: example\n").unwrap();
        let markdown = dir.path().join("post.md");
        std::fs::write(
            &markdown,
            format!(
                "---\n{}---\nBody\n",
                serde_yaml::to_string(&receipts).unwrap()
            ),
        )
        .unwrap();
        for (action, expected) in [
            (
                BlogCmd::Status {
                    brand: "vesta".into(),
                    slug: "example".into(),
                },
                ExitCode::SUCCESS,
            ),
            (BlogCmd::Publish { file: post.clone() }, ExitCode::SUCCESS),
            (BlogCmd::Record { file: post }, ExitCode::SUCCESS),
            (
                BlogCmd::ExportReceipts {
                    brand: "vesta".into(),
                    slug: "example".into(),
                },
                ExitCode::SUCCESS,
            ),
            (
                BlogCmd::ExportReceipts {
                    brand: "vesta".into(),
                    slug: "other".into(),
                },
                ExitCode::FAILURE,
            ),
            (
                BlogCmd::ImportReceipts { file: markdown },
                ExitCode::SUCCESS,
            ),
            (
                BlogCmd::Handle {
                    brand: "vesta".into(),
                    provider: "threads".into(),
                    handle: "sample".into(),
                },
                ExitCode::SUCCESS,
            ),
            (
                BlogCmd::Link {
                    brand: "vesta".into(),
                    slug: "example".into(),
                    provider: "threads".into(),
                    url: "https://www.threads.com/@sample/post/C1example".into(),
                },
                ExitCode::SUCCESS,
            ),
            // The status has no connected threads account, so preflight
            // reports blockers and fails without sending anything.
            (
                BlogCmd::Preflight {
                    brand: "vesta".into(),
                    slug: "example".into(),
                    providers: vec!["threads".into()],
                },
                ExitCode::FAILURE,
            ),
            (
                BlogCmd::Preflight {
                    brand: "vesta".into(),
                    slug: "example".into(),
                    providers: vec!["myspace".into()],
                },
                ExitCode::FAILURE,
            ),
        ] {
            assert_eq!(run_as("navigator", host, action).await, expected);
        }
    }

    #[tokio::test]
    async fn a_gateway_error_on_a_read_asks_for_a_retry() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503).set_body_string("unavailable"))
            .mount(&server)
            .await;
        let error = send(
            &server.uri(),
            "test-session",
            Method::GET,
            "/app/api/blog/x/y",
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("retry the read in a few seconds"), "{error}");
    }

    #[test]
    fn receipt_import_requires_frontmatter_and_every_reviewed_field() {
        assert!(read_receipt_metadata("no frontmatter")
            .unwrap_err()
            .to_string()
            .contains("YAML frontmatter"));
        assert!(read_receipt_metadata("---\nkind: post\nbrand: neon\n---\n")
            .unwrap_err()
            .to_string()
            .contains("missing slug"));
    }

    #[tokio::test]
    async fn a_lost_blog_request_and_an_absent_receipt_file_are_named() {
        let base = "http://127.0.0.1:1";
        let error = send(base, "t", Method::POST, "/app/api/blog/record", None)
            .await
            .unwrap_err();
        assert!(
            error.to_string().ends_with("POST /app/api/blog/record"),
            "{error}"
        );
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent.csv");
        let code = import_receipts("navigator", Some(base), &absent).await;
        assert_ne!(code, ExitCode::SUCCESS);
    }
}
