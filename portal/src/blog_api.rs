//! Brand Post HTTP handlers for authored Markdown, scheduling, and provider links.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use model::social::{PostReceiptMetadata, PostSourceInput, PostSourceStatus};
use serde::Deserialize;
use serde_json::json;
use store::posts::{AccountAlias, SocialLink, SourceCaptions, SourcePost};
use store::social_accounts::SocialProvider;
use store::social_publications::SocialPublication;
use workflows::social_publish::{SocialPublishStatus, SocialWorkflowState};

use crate::api::{AdminSession, ApiError, ApiState};
use crate::session::SessionData;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublishPost {
    brand: String,
    slug: String,
    title: String,
    description: String,
    facebook_caption: Option<String>,
    instagram_caption: Option<String>,
    threads_caption: Option<String>,
    youtube_caption: Option<String>,
    tiktok_caption: Option<String>,
    linkedin_caption: Option<String>,
    x_caption: Option<String>,
    body_markdown: String,
    providers: Vec<SocialProvider>,
    account_ids: std::collections::BTreeMap<String, String>,
    publish_at: Option<DateTime<Utc>>,
    video_asset: Option<String>,
    tiktok_ai_generated: Option<bool>,
}

/// Store approved website copy without scheduling provider delivery.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RecordPost {
    brand: String,
    slug: String,
    title: String,
    description: String,
    body_markdown: String,
    publish_at: DateTime<Utc>,
    video_asset: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum RecordInput {
    Source(Box<PostSourceInput>),
    Post(RecordPost),
    Receipts(PostReceiptMetadata),
}

pub(crate) async fn record(
    State(state): State<ApiState>,
    AdminSession(actor): AdminSession,
    Json(input): Json<RecordInput>,
) -> Result<Response, BlogError> {
    let input = match input {
        RecordInput::Source(source) => return record_source(&state, &actor, *source).await,
        RecordInput::Post(post) => post,
        RecordInput::Receipts(metadata) => {
            authorize(&state, &actor, &metadata.brand).await?;
            let changed = store::posts::import_receipts(&state.application_store, metadata)
                .await
                .map_err(receipt_error)?;
            return Ok(Json(json!({"changed":changed})).into_response());
        }
    };
    authorize(&state, &actor, &input.brand).await?;
    let now = Utc::now();
    if input.publish_at > now {
        return Err(BlogError::Invalid(
            "record requires a publication time in the past".into(),
        ));
    }
    if let Some(post) =
        store::posts::find_by_brand_slug(&state.application_store, &input.brand, &input.slug)
            .await
            .map_err(database)?
    {
        return Err(BlogError::AlreadyExists(post.id));
    }
    let vertical_video = match &input.video_asset {
        Some(key) => Some(register_video(&state, &input.brand, key).await?),
        None => None,
    };
    let source = SourcePost {
        brand_key: &input.brand,
        slug: &input.slug,
        title: &input.title,
        description: &input.description,
        body_html: "",
        body_markdown: Some(&input.body_markdown),
        status: "published",
        publish_at: input.publish_at,
        video_asset: input.video_asset.as_deref(),
        vertical_video,
        tiktok_ai_generated: None,
        captions: SourceCaptions::default(),
        accounts: &[],
        social_links: &[],
    };
    let result = store::posts::import_source(&state.application_store, &source, now)
        .await
        .map_err(|error| BlogError::Invalid(error.to_string()))?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"post_id":result.post_id,"status":result.status})),
    )
        .into_response())
}

async fn record_source(
    state: &ApiState,
    actor: &SessionData,
    input: PostSourceInput,
) -> Result<Response, BlogError> {
    let post = input.post_source;
    authorize(state, actor, &post.brand).await?;
    let now = Utc::now();
    let accounts = source_accounts(&post, now)?;
    let existing =
        store::posts::find_by_brand_slug(&state.application_store, &post.brand, &post.slug)
            .await
            .map_err(database)?;
    let saved_links = existing
        .as_ref()
        .map_or(&[][..], |row| row.social_links.as_slice());
    let confirmed_links = if existing.is_some()
        && post
            .social_links
            .as_ref()
            .is_some_and(|links| !links.is_empty())
    {
        store::posts::export_receipts(&state.application_store, &post.brand, &post.slug)
            .await
            .map_err(receipt_error)?
            .social_links
    } else {
        Vec::new()
    };
    let links = source_links(post.social_links, saved_links, &confirmed_links)?;
    if let Some(key) = &post.video_asset {
        register_video(state, &post.brand, key).await?;
    }
    let source = SourcePost {
        brand_key: &post.brand,
        slug: &post.slug,
        title: &post.title,
        description: &post.description,
        body_html: "",
        body_markdown: Some(&input.body_markdown),
        status: post.status.as_str(),
        publish_at: post.publish_at,
        video_asset: post.video_asset.as_deref(),
        vertical_video: post.vertical_video,
        tiktok_ai_generated: post.tiktok_ai_generated,
        captions: SourceCaptions {
            facebook: post.facebook_caption.as_deref(),
            instagram: post.instagram_caption.as_deref(),
            threads: post.threads_caption.as_deref(),
            youtube: post.youtube_caption.as_deref(),
            tiktok: post.tiktok_caption.as_deref(),
            linkedin: post.linkedin_caption.as_deref(),
            x: post.x_caption.as_deref(),
        },
        accounts: &accounts,
        social_links: &links,
    };
    let result = store::posts::import_authored_source(
        &state.application_store,
        &source,
        now,
        existing.as_ref(),
    )
    .await
    .map_err(receipt_error)?;
    let status = if existing.is_some() {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((
        status,
        Json(json!({"post_id": result.post_id, "status": result.status})),
    )
        .into_response())
}

fn source_accounts(
    post: &model::social::PostSourceMetadata,
    now: DateTime<Utc>,
) -> Result<Vec<AccountAlias>, BlogError> {
    if post.status == PostSourceStatus::Published && post.publish_at > now {
        return Err(BlogError::Invalid(
            "a published Post requires a publication time in the past".into(),
        ));
    }
    if post.status != PostSourceStatus::Draft
        && matches!(
            (&post.video_asset, post.vertical_video),
            (Some(_), None) | (None, Some(true))
        )
    {
        return Err(BlogError::Invalid(
            "a published or scheduled video Post needs both video_asset and vertical_video".into(),
        ));
    }
    let mut providers = std::collections::BTreeSet::new();
    post.accounts
        .iter()
        .map(|entry| {
            let provider = entry.provider.as_str();
            if !providers.insert(provider) {
                return Err(BlogError::Invalid(
                    "each provider may appear only once".into(),
                ));
            }
            Ok(AccountAlias {
                provider: provider.into(),
                provider_account_id: entry.account.clone(),
            })
        })
        .collect()
}

fn source_links(
    declared: Option<Vec<model::social::PostReceiptLink>>,
    existing: &[SocialLink],
    confirmed: &[model::social::PostReceiptLink],
) -> Result<Vec<SocialLink>, BlogError> {
    let mut links = existing.to_vec();
    let mut providers = std::collections::BTreeSet::new();
    for link in declared.into_iter().flatten() {
        link.validate().map_err(BlogError::Invalid)?;
        if !providers.insert(link.provider.clone()) {
            return Err(BlogError::Invalid(
                "each provider link may appear only once".into(),
            ));
        }
        let verified = confirmed.contains(&link);
        let incoming = SocialLink {
            provider: link.provider,
            account: link.account,
            post_id: Some(link.post_id),
            permalink: Some(link.permalink),
        };
        let saved = links
            .iter_mut()
            .find(|saved| saved.provider == incoming.provider);
        if saved.as_deref() == Some(&incoming) {
            continue;
        }
        if !verified || saved.as_deref().is_some_and(|link| link.post_id.is_some()) {
            return Err(BlogError::Invalid(
                "the Post source must match a recorded provider link or a confirmed receipt".into(),
            ));
        }
        if let Some(saved) = saved {
            *saved = incoming;
        } else {
            links.push(incoming);
        }
    }
    Ok(links)
}

/// Native website form for the same approved Post command used by the CLI.
#[derive(Clone, Deserialize)]
pub(crate) struct SchedulePost {
    #[serde(default, rename = "_csrf")]
    csrf_token: String,
    brand: String,
    slug: String,
    title: String,
    description: String,
    facebook_caption: Option<String>,
    instagram_caption: Option<String>,
    threads_caption: Option<String>,
    youtube_caption: Option<String>,
    tiktok_caption: Option<String>,
    linkedin_caption: Option<String>,
    x_caption: Option<String>,
    body_markdown: String,
    publish_at: String,
    video_asset: String,
    tiktok_ai_generated: String,
    facebook: Option<String>,
    instagram: Option<String>,
    threads: Option<String>,
    youtube: Option<String>,
    tiktok: Option<String>,
    linkedin: Option<String>,
    x: Option<String>,
}

impl SchedulePost {
    fn into_publish(self) -> Result<PublishPost, BlogError> {
        let publish_at = if self.publish_at.trim().is_empty() {
            None
        } else {
            Some(DateTime::parse_from_rfc3339(self.publish_at.trim())
                .map_err(|_| BlogError::Invalid("Use a publication time with its UTC offset, such as 2026-10-19T09:00:00-05:00.".into()))?
                .with_timezone(&Utc))
        };
        let mut providers = Vec::new();
        let mut account_ids = std::collections::BTreeMap::new();
        for (provider, account) in [
            (SocialProvider::Facebook, self.facebook),
            (SocialProvider::Instagram, self.instagram),
            (SocialProvider::Threads, self.threads),
            (SocialProvider::Youtube, self.youtube),
            (SocialProvider::Tiktok, self.tiktok),
            (SocialProvider::Linkedin, self.linkedin),
            (SocialProvider::X, self.x),
        ] {
            if let Some(account) = account.filter(|value| !value.trim().is_empty()) {
                account_ids.insert(provider.as_str().to_string(), account);
                providers.push(provider);
            }
        }
        let tiktok_ai_generated = match self.tiktok_ai_generated.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        };
        // Native form submissions encode textarea line breaks as CRLF.
        let caption = |value: Option<String>| {
            value
                .filter(|text| !text.trim().is_empty())
                .map(|text| text.replace("\r\n", "\n"))
        };
        Ok(PublishPost {
            brand: self.brand,
            slug: self.slug,
            title: self.title,
            description: self.description,
            facebook_caption: caption(self.facebook_caption),
            instagram_caption: caption(self.instagram_caption),
            threads_caption: caption(self.threads_caption),
            youtube_caption: caption(self.youtube_caption),
            tiktok_caption: caption(self.tiktok_caption),
            linkedin_caption: caption(self.linkedin_caption),
            x_caption: caption(self.x_caption),
            body_markdown: self.body_markdown,
            providers,
            account_ids,
            publish_at,
            video_asset: (!self.video_asset.trim().is_empty()).then_some(self.video_asset),
            tiktok_ai_generated,
        })
    }
}

pub(crate) async fn schedule(
    State(state): State<ApiState>,
    AdminSession(actor): AdminSession,
    axum::Form(input): axum::Form<SchedulePost>,
) -> Result<Response, BlogError> {
    let result = match input.clone().into_publish() {
        Ok(command) => publish(State(state), AdminSession(actor), Json(command)).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(_) => Ok(axum::response::Redirect::to("/app/social/calendar").into_response()),
        Err(BlogError::Api(error)) if !matches!(error, ApiError::Db(_)) => {
            Err(BlogError::Api(error))
        }
        Err(error) => {
            let message = match error {
                BlogError::Invalid(message) => message,
                BlogError::AlreadyPublic(_) => "This Post is already public. Review its status before scheduling again.".into(),
                _ => "The publisher is unavailable. Your entered copy is preserved below; review the calendar before retrying.".into(),
            };
            Ok((
                StatusCode::UNPROCESSABLE_ENTITY,
                axum::response::Html(schedule_refusal(&input, &message)),
            )
                .into_response())
        }
    }
}

/// A refused native submission retains its authored copy without putting it in a URL.
fn schedule_refusal(input: &SchedulePost, message: &str) -> String {
    let mut fields = Vec::new();
    for (name, label, value) in [
        ("brand", "Brand", input.brand.as_str()),
        ("slug", "Slug", &input.slug),
        ("title", "Title", &input.title),
        (
            "description",
            "Website description (200 characters maximum)",
            &input.description,
        ),
        ("body_markdown", "Website Post", &input.body_markdown),
        (
            "publish_at",
            "Publication time (with UTC offset)",
            &input.publish_at,
        ),
        ("video_asset", "Uploaded video asset", &input.video_asset),
        (
            "tiktok_ai_generated",
            "Model-generated video (true or false)",
            &input.tiktok_ai_generated,
        ),
    ] {
        fields.push(if name == "body_markdown" {
            webapp::components::Field::textarea(label, name, value, 5)
        } else {
            webapp::components::Field::text(label, name, value)
        });
    }
    for (name, label, value) in [
        (
            "facebook_caption",
            "Facebook caption",
            &input.facebook_caption,
        ),
        (
            "instagram_caption",
            "Instagram caption",
            &input.instagram_caption,
        ),
        ("threads_caption", "Threads caption", &input.threads_caption),
        ("youtube_caption", "YouTube caption", &input.youtube_caption),
        ("tiktok_caption", "TikTok caption", &input.tiktok_caption),
        (
            "linkedin_caption",
            "LinkedIn caption",
            &input.linkedin_caption,
        ),
        ("x_caption", "X caption", &input.x_caption),
    ] {
        fields.push(webapp::components::Field::textarea(
            label,
            name,
            value.as_deref().unwrap_or(""),
            4,
        ));
    }
    for (provider, value) in [
        ("facebook", &input.facebook),
        ("instagram", &input.instagram),
        ("threads", &input.threads),
        ("youtube", &input.youtube),
        ("tiktok", &input.tiktok),
        ("linkedin", &input.linkedin),
        ("x", &input.x),
    ] {
        if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
            fields.push(webapp::components::Field::select(
                format!("{provider} destination"),
                provider,
                vec![webapp::components::Choice::new(value, value)],
                Some(value.clone()),
            ));
        }
    }
    webapp::brand_blog_posts::schedule_refusal_html(
        &input.brand,
        &input.csrf_token,
        message,
        fields,
    )
}

#[derive(Debug)]
pub(crate) enum BlogError {
    Api(ApiError),
    Invalid(String),
    Conflict(String),
    AlreadyPublic(uuid::Uuid),
    AlreadyExists(uuid::Uuid),
    Unavailable,
}

impl From<ApiError> for BlogError {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl IntoResponse for BlogError {
    fn into_response(self) -> Response {
        let (status, body) = match self {
            Self::Api(error) => return error.into_response(),
            Self::Invalid(error) => (StatusCode::UNPROCESSABLE_ENTITY, json!({"error":error})),
            Self::Conflict(error) => (StatusCode::CONFLICT, json!({"error":error})),
            Self::AlreadyPublic(id) => (
                StatusCode::CONFLICT,
                json!({"error":"Post already public; inspect its status before another publication","post_id":id}),
            ),
            Self::AlreadyExists(id) => (
                StatusCode::CONFLICT,
                json!({"error":"Post already exists; inspect its status before recording","post_id":id}),
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"social publisher unavailable"}),
            ),
        };
        (status, Json(body)).into_response()
    }
}

fn database(error: impl std::fmt::Display) -> BlogError {
    BlogError::Api(ApiError::Db(error.to_string()))
}

async fn authorize(state: &ApiState, actor: &SessionData, brand: &str) -> Result<(), BlogError> {
    let person = actor.person_id.ok_or(ApiError::Forbidden)?;
    let keys = store::posts::manageable_brand_keys(&state.application_store, actor.role, person)
        .await
        .map_err(database)?;
    if keys.iter().any(|key| key == brand) {
        Ok(())
    } else {
        Err(ApiError::NotFound.into())
    }
}

fn receipt_error(error: store::posts::PostError) -> BlogError {
    match error {
        store::posts::PostError::NotFound => ApiError::NotFound.into(),
        store::posts::PostError::Db(_) => database(error),
        store::posts::PostError::ApprovedSchedule | store::posts::PostError::ConcurrentPostEdit => {
            BlogError::Conflict(error.to_string())
        }
        _ => BlogError::Invalid(error.to_string()),
    }
}

#[derive(Deserialize)]
pub(crate) struct BlogStatusQuery {
    #[serde(default)]
    receipt_metadata: bool,
}

pub(crate) async fn status(
    State(state): State<ApiState>,
    AdminSession(actor): AdminSession,
    Path((brand, slug)): Path<(String, String)>,
    Query(query): Query<BlogStatusQuery>,
) -> Result<Response, BlogError> {
    authorize(&state, &actor, &brand).await?;
    if query.receipt_metadata {
        let metadata = store::posts::export_receipts(&state.application_store, &brand, &slug)
            .await
            .map_err(receipt_error)?;
        return Ok(Json(metadata).into_response());
    }
    let accounts = store::social_accounts::for_actor(
        &state.application_store,
        actor.role,
        actor.person_id.ok_or(ApiError::Forbidden)?,
    )
    .await
    .map_err(database)?
    .into_iter()
    .filter(|account| account.brand_key == brand)
    .collect::<Vec<_>>();
    let post = store::posts::find_by_brand_slug(&state.application_store, &brand, &slug)
        .await
        .map_err(database)?;
    let receipts = match &post {
        Some(post) => store::social_publications::for_posts(&state.application_store, &[post.id])
            .await
            .map_err(database)?,
        None => Vec::new(),
    };
    let observed = match &post {
        Some(post) => read_social_run(post).await,
        None => None,
    };
    let (publications, workflow) = match &post {
        Some(post) => social_status(post, &accounts, &receipts, observed.as_ref(), Utc::now()),
        None => (Vec::new(), None),
    };
    let connection_setup = [
        "facebook",
        "instagram",
        "threads",
        "youtube",
        "linkedin",
        "x",
        "tiktok",
    ]
    .into_iter()
    .map(|provider| {
        (
            provider,
            crate::social_oauth::connection_configured(provider),
        )
    })
    .collect::<std::collections::BTreeMap<_, _>>();
    Ok(Json(json!({
        "post":post,"publications":publications,"accounts":accounts,
        "connection_setup":connection_setup,
        "publisher_configured":publisher_configured(),"workflow":workflow
    }))
    .into_response())
}

async fn read_social_run(post: &store::posts::Post) -> Option<SocialPublishStatus> {
    let request = social_request(post)?;
    let (ingress, token) = workflows::trigger::dbos_ingress_from_env().ok()?;
    workflows::trigger::read_dbos_social_publisher_status(&ingress, &token, &request)
        .await
        .ok()
        .flatten()
}

fn social_request(post: &store::posts::Post) -> Option<workflows::SocialPublishRequest> {
    (!post.selected_social_accounts.is_empty() && post.status != "draft").then_some(
        workflows::SocialPublishRequest {
            post_id: post.id,
            publish_at: post.publish_at?,
        },
    )
}

#[derive(serde::Serialize)]
struct SocialStatus<'a> {
    workflow_id: String,
    state: &'static str,
    worker_state: Option<SocialWorkflowState>,
    failure: Option<&'a str>,
    last_attempt_at: Option<DateTime<Utc>>,
}

/// Display pending destinations without reserving a provider write in the worker's store.
fn social_status<'a>(
    post: &store::posts::Post,
    accounts: &[store::social_accounts::SocialAccount],
    receipts: &[SocialPublication],
    observed: Option<&'a SocialPublishStatus>,
    now: DateTime<Utc>,
) -> (Vec<serde_json::Value>, Option<SocialStatus<'a>>) {
    let mut publications: Vec<_> = receipts.iter().map(|row| json!(row)).collect();
    let Some(request) = social_request(post) else {
        return (publications, None);
    };
    let workflow_id =
        workflows::trigger::social_publisher_workflow_id(request.post_id, request.publish_at);
    let observed = observed.filter(|status| status.workflow_id == workflow_id);
    let worker_state = observed.map(|status| status.state);
    let failure = observed.and_then(|status| status.failure.as_deref());
    let last_attempt_at = receipts.iter().filter_map(|row| row.last_attempt_at).max();
    // Historic confirmations and durable task receipts are evidence of delivery work
    // even when they predate the attempt timestamp.
    let has_attempt = last_attempt_at.is_some()
        || receipts
            .iter()
            .any(|row| row.provider_task_id.is_some() || row.provider_post_id.is_some());
    let state = match worker_state {
        Some(SocialWorkflowState::Failed) => "failed",
        Some(SocialWorkflowState::Cancelled) => "cancelled",
        Some(SocialWorkflowState::Succeeded) => "succeeded",
        _ if post.status == "cancelled" => "cancelled",
        _ if request.publish_at > now => "scheduled",
        _ if !has_attempt && now - request.publish_at >= chrono::Duration::minutes(5) => "stalled",
        Some(SocialWorkflowState::Queued) => "queued",
        Some(SocialWorkflowState::Running) => "running",
        None => "unknown",
    };
    let mut selected = std::collections::BTreeSet::new();
    for account in accounts {
        let provider = account.provider.as_str();
        if account.brand_key == post.brand_key
            && post.selected_social_accounts.contains(&account.id)
            && !receipts.iter().any(|row| row.provider == provider)
        {
            selected.insert(provider);
        }
    }
    for provider in selected {
        publications.push(json!({
            "id": store::social_publications::publication_key(post.id, provider),
            "post_id": post.id,
            "provider": provider,
            "state": match state {
                "failed" | "cancelled" => state,
                "succeeded" => "unknown",
                _ => "pending",
            },
            "attempt_count": 0,
            "last_attempt_at": null,
            "last_error": failure,
        }));
    }
    (
        publications,
        Some(SocialStatus {
            workflow_id,
            state,
            worker_state,
            failure,
            last_attempt_at,
        }),
    )
}

fn publisher_configured() -> bool {
    workflows::trigger::dbos_ingress_from_env().is_ok()
}

async fn selected_accounts(
    state: &ApiState,
    actor: &SessionData,
    input: &PublishPost,
) -> Result<Vec<AccountAlias>, BlogError> {
    if input.providers.is_empty() {
        return Err(BlogError::Invalid("choose at least one provider".into()));
    }
    if input.account_ids.len() != input.providers.len() {
        return Err(BlogError::Invalid(
            "account_ids must identify every requested provider account".into(),
        ));
    }
    let person = actor.person_id.ok_or(ApiError::Forbidden)?;
    let connected = store::social_accounts::for_actor(&state.application_store, actor.role, person)
        .await
        .map_err(database)?;
    let mut accounts = Vec::new();
    for provider in &input.providers {
        if accounts
            .iter()
            .any(|account: &AccountAlias| account.provider == provider.as_str())
        {
            return Err(BlogError::Invalid(
                "each provider may appear only once".into(),
            ));
        }
        let matches: Vec<_> = connected
            .iter()
            .filter(|account| {
                account.brand_key == input.brand
                    && account.provider == *provider
                    && account.status == "connected"
            })
            .collect();
        let [account] = matches.as_slice() else {
            return Err(BlogError::Invalid(format!(
                "{} requires exactly one connected account for this Brand",
                provider.as_str()
            )));
        };
        if input.account_ids.get(provider.as_str()) != Some(&account.provider_account_id) {
            return Err(BlogError::Invalid(format!(
                "{} account does not match the approved destination",
                provider.as_str()
            )));
        }
        if !provider.missing_scopes(&account.scopes).is_empty() {
            return Err(BlogError::Invalid(format!(
                "{} needs reconnection with publishing permissions",
                provider.as_str()
            )));
        }
        accounts.push(AccountAlias {
            provider: provider.as_str().into(),
            provider_account_id: account.provider_account_id.clone(),
        });
    }
    Ok(accounts)
}

async fn register_video(state: &ApiState, brand: &str, key: &str) -> Result<bool, BlogError> {
    if !key.starts_with(&format!("img/{brand}/")) || !crate::public_asset_key_is_safe(key) {
        return Err(BlogError::Invalid(
            "video_asset must be below img/<brand>/".into(),
        ));
    }
    let bytes = state.assets_storage.get(key).await.map_err(database)?.bytes;
    if bytes.len() > crate::assets_api::MAX_VIDEO_UPLOAD_BYTES {
        return Err(BlogError::Invalid(
            "video_asset exceeds the 64 MiB upload limit".into(),
        ));
    }
    let (width, height) = crate::admin::mp4_display_dimensions(&bytes)
        .ok_or_else(|| BlogError::Invalid("video_asset must be a readable MP4 video".into()))?;
    match store::posts::find_video(&state.application_store, key)
        .await
        .map_err(database)?
    {
        Some(video) if video.brand_key != brand => {
            return Err(BlogError::Invalid("video belongs to another Brand".into()))
        }
        Some(video) if video.width != width || video.height != height => {
            return Err(BlogError::Invalid(
                "registered video changed; upload under a new key".into(),
            ))
        }
        Some(_) => {}
        None => {
            store::posts::record_video(&state.application_store, brand, key, width, height)
                .await
                .map_err(database)?;
        }
    }
    Ok(height > width)
}

async fn prepare(
    state: &ApiState,
    actor: &SessionData,
    input: &PublishPost,
    now: DateTime<Utc>,
) -> Result<workflows::SocialPublishRequest, BlogError> {
    authorize(state, actor, &input.brand).await?;
    let existing =
        store::posts::find_by_brand_slug(&state.application_store, &input.brand, &input.slug)
            .await
            .map_err(database)?;
    if let Some(post) = &existing {
        // Repeating a command cannot move a live Post onto a new send schedule.
        if post.status == "published"
            || (post.status == "scheduled" && post.publish_at.is_some_and(|at| at <= now))
        {
            return Err(BlogError::AlreadyPublic(post.id));
        }
        if post.status == "cancelled" && input.publish_at.is_none() {
            return Err(BlogError::Invalid(
                "a cancelled Post needs a new future publish_at".into(),
            ));
        }
    }
    let accounts = selected_accounts(state, actor, input).await?;
    let publish_at = input
        .publish_at
        .or_else(|| {
            existing
                .as_ref()
                .filter(|post| post.status == "scheduled")
                .and_then(|post| post.publish_at)
        })
        .unwrap_or(now + chrono::Duration::seconds(2));
    if publish_at <= now {
        return Err(BlogError::Invalid(
            "publish_at must be in the future".into(),
        ));
    }
    let vertical_video = match &input.video_asset {
        Some(key) => Some(register_video(state, &input.brand, key).await?),
        None => None,
    };
    let source = SourcePost {
        brand_key: &input.brand,
        slug: &input.slug,
        title: &input.title,
        description: &input.description,
        body_html: "",
        body_markdown: Some(&input.body_markdown),
        status: "scheduled",
        publish_at,
        video_asset: input.video_asset.as_deref(),
        vertical_video,
        tiktok_ai_generated: input.tiktok_ai_generated,
        captions: SourceCaptions {
            facebook: input.facebook_caption.as_deref(),
            instagram: input.instagram_caption.as_deref(),
            threads: input.threads_caption.as_deref(),
            youtube: input.youtube_caption.as_deref(),
            tiktok: input.tiktok_caption.as_deref(),
            linkedin: input.linkedin_caption.as_deref(),
            x: input.x_caption.as_deref(),
        },
        accounts: &accounts,
        social_links: existing
            .as_ref()
            .map_or(&[][..], |post| post.social_links.as_slice()),
    };
    let result = store::posts::import_source(&state.application_store, &source, now)
        .await
        .map_err(|error| BlogError::Invalid(error.to_string()))?;
    if !result.social_scheduled || !result.unresolved_accounts.is_empty() {
        return Err(BlogError::Invalid(
            "schedule held or an account disconnected; inspect Post status".into(),
        ));
    }
    Ok(workflows::SocialPublishRequest {
        post_id: result.post_id,
        publish_at: result.publish_at,
    })
}

pub(crate) async fn publish(
    State(state): State<ApiState>,
    AdminSession(actor): AdminSession,
    Json(input): Json<PublishPost>,
) -> Result<Response, BlogError> {
    authorize(&state, &actor, &input.brand).await?;
    let (ingress, token) =
        workflows::trigger::dbos_ingress_from_env().map_err(|_| BlogError::Unavailable)?;
    queue_publication_dbos(&state, &actor, &input, &ingress, &token).await
}

/// Queue the publication after the caller authorizes the Brand.
async fn queue_publication_dbos(
    state: &ApiState,
    actor: &SessionData,
    input: &PublishPost,
    ingress: &str,
    token: &str,
) -> Result<Response, BlogError> {
    let request = prepare(state, actor, input, Utc::now()).await?;
    workflows::trigger::start_dbos_social_publisher(
        ingress,
        token,
        &serde_json::json!({
            "workflow_id":
                workflows::trigger::social_publisher_workflow_id(
                    request.post_id,
                    request.publish_at,
                ),
            "request": request,
        }),
    )
    .await
    .map_err(database)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "post_id":request.post_id,"status":"scheduled","publish_at":request.publish_at,
            "outcome":"queued","brand":input.brand,"account_ids":input.account_ids
        })),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Handle {
    handle: String,
}

pub(crate) async fn handle(
    State(state): State<ApiState>,
    AdminSession(actor): AdminSession,
    Path((brand, provider)): Path<(String, String)>,
    Json(input): Json<Handle>,
) -> Result<Response, BlogError> {
    authorize(&state, &actor, &brand).await?;
    store::social_handles::set(&state.application_store, &brand, &provider, &input.handle)
        .await
        .map_err(|error| BlogError::Invalid(error.to_string()))?;
    Ok(Json(json!({"brand":brand,"provider":provider,"handle":input.handle})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Link {
    post_id: String,
    permalink: String,
}

pub(crate) async fn link(
    State(state): State<ApiState>,
    AdminSession(actor): AdminSession,
    Path((brand, slug, provider)): Path<(String, String, String)>,
    Json(input): Json<Link>,
) -> Result<Response, BlogError> {
    authorize(&state, &actor, &brand).await?;
    let post = store::posts::find_by_brand_slug(&state.application_store, &brand, &slug)
        .await
        .map_err(database)?
        .ok_or(ApiError::NotFound)?;
    let link = store::posts::encode_social_link(
        &state.application_store,
        post.id,
        &provider,
        &input.post_id,
        Some(&input.permalink),
    )
    .await
    .map_err(|error| BlogError::Invalid(error.to_string()))?;
    Ok(Json(link).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduled_status_lists_selected_accounts_and_distinguishes_stalled_and_failed() {
        let at = DateTime::parse_from_rfc3339("2030-10-19T14:00:00Z")
            .unwrap()
            .to_utc();
        let post: store::posts::Post = serde_json::from_value(json!({
            "id": uuid::Uuid::from_u128(1),
            "brand_key": "sample", "slug":"sample-article",
            "title":"Article", "description":"Short summary", "body_html":"Article text",
            "status":"scheduled", "publish_at": at, "inserted_at": at, "updated_at": at,
            "vertical_video": false,
            "selected_social_accounts": ["selected-a", "selected-b", "other-firm"],
            "social_links": [],
        }))
        .unwrap();
        let account = |brand, id, provider| -> store::social_accounts::SocialAccount {
            serde_json::from_value(json!({
                "id": id, "firm_id": uuid::Uuid::from_u128(2), "brand_key":brand,
                "provider":provider, "provider_account_id":id, "scopes":[], "status":"connected",
                "connected_by_person_id":uuid::Uuid::from_u128(3), "inserted_at":at,"updated_at":at,
            }))
            .unwrap()
        };
        let accounts = [
            account("sample", "selected-a", "facebook"),
            account("sample", "selected-b", "instagram"),
            account("sample", "ignored", "x"),
            account("other", "other-firm", "threads"),
        ];
        let worker = SocialPublishStatus {
            workflow_id: workflows::trigger::social_publisher_workflow_id(post.id, at),
            state: SocialWorkflowState::Running,
            failure: None,
        };
        let (pending, status) = social_status(&post, &accounts, &[], Some(&worker), at);
        assert_eq!(status.unwrap().state, "running");
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0]["provider"], "facebook");
        assert_eq!(pending[1]["provider"], "instagram");
        assert!(pending.iter().all(|row| row["state"] == "pending"));

        let after_grace = at + chrono::Duration::minutes(6);
        let (_, status) = social_status(&post, &accounts, &[], Some(&worker), after_grace);
        assert_eq!(status.unwrap().state, "stalled");
        let failed = SocialPublishStatus {
            state: SocialWorkflowState::Failed,
            failure: Some("The synthetic worker failed.".into()),
            ..worker
        };
        let (publications, status) =
            social_status(&post, &accounts, &[], Some(&failed), after_grace);
        assert_eq!(status.unwrap().failure, failed.failure.as_deref());
        assert!(publications.iter().all(|row| row["state"] == "failed"));
    }

    #[test]
    fn an_authored_video_must_declare_its_orientation_before_scheduling() {
        let now = "2030-10-19T13:00:00Z".parse().unwrap();
        let mut post: model::social::PostSourceMetadata = serde_json::from_value(json!({
            "kind": "post", "brand": "sample", "slug": "sample-video", "title": "Sample",
            "description": "Short summary", "status": "draft",
            "publish_at": "2030-10-19T14:00:00Z", "video_asset": "img/sample/video.mp4",
            "accounts": [{"provider": "instagram", "account": "selected"}],
        }))
        .unwrap();
        assert_eq!(
            source_accounts(&post, now).unwrap()[0].provider_account_id,
            "selected"
        );
        post.status = PostSourceStatus::Published;
        assert!(source_accounts(&post, now).is_err());
        post.status = PostSourceStatus::Scheduled;
        assert!(source_accounts(&post, now).is_err());
        post.vertical_video = Some(true);
        post.accounts.push(model::social::PostSourceAccount {
            provider: SocialProvider::Instagram,
            account: "second".into(),
        });
        assert!(source_accounts(&post, now).is_err());
    }

    #[test]
    fn source_receipts_preserve_earlier_links_and_refuse_replacements() {
        let link = |post_id: &str| model::social::PostReceiptLink {
            provider: "facebook".into(),
            account: "sample".into(),
            post_id: post_id.into(),
            permalink: format!("https://www.facebook.com/sample/posts/{post_id}"),
        };
        assert!(source_links(Some(vec![link("1")]), &[], &[]).is_err());
        let links = source_links(Some(vec![link("1")]), &[], &[link("1")]).unwrap();
        assert_eq!(source_links(None, &links, &[]).unwrap(), links);
        assert_eq!(
            source_links(Some(vec![link("1")]), &links, &[]).unwrap(),
            links
        );
        assert!(source_links(Some(vec![link("2")]), &links, &[link("2")]).is_err());
        assert!(source_links(Some(vec![link("1"), link("1")]), &[], &[link("1")]).is_err());
        let wrong_owner = model::social::PostReceiptLink {
            account: "other".into(),
            ..link("1")
        };
        assert!(source_links(Some(vec![wrong_owner]), &[], &[]).is_err());
    }

    #[tokio::test]
    async fn the_blog_record_route_imports_authored_markdown_with_brand_authority() {
        use axum::body::{to_bytes, Body};
        use axum::http::{header, Request};
        use store::persons::Role;
        use tower::ServiceExt;

        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_compiled_brands_postgres(&db).await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let app = crate::api::routes().with_state(state);
            let person = uuid::Uuid::now_v7();
            let mut owner = SessionData::fresh("synthetic-owner", Role::Owner);
            owner.person_id = Some(person);
            let mut other_admin = SessionData::fresh("synthetic-admin", Role::Admin);
            other_admin.person_id = Some(uuid::Uuid::now_v7());
            let request = |session: &SessionData, body: &serde_json::Value| {
                Request::post("/app/api/blog/record")
                    .header(header::CONTENT_TYPE, "application/json")
                    .extension(session.clone())
                    .body(Body::from(body.to_string()))
                    .unwrap()
            };
            let mut post = json!({
                "post_source": {
                    "kind":"post", "brand":"neon", "slug":"authored-test", "title":"Synthetic",
                    "description":"Synthetic description", "status":"published",
                    "publish_at": Utc::now() - chrono::Duration::minutes(1),
                },
                "body_markdown":"The **article**.",
            });
            let refused = app
                .clone()
                .oneshot(request(&other_admin, &post))
                .await
                .unwrap();
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            let created = app.clone().oneshot(request(&owner, &post)).await.unwrap();
            assert_eq!(created.status(), StatusCode::CREATED);
            let repeated = app.clone().oneshot(request(&owner, &post)).await.unwrap();
            assert_eq!(repeated.status(), StatusCode::OK);
            let body = |response: Response| async move {
                let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            };
            assert_eq!(body(created).await, body(repeated).await);
            let row = store::posts::find_by_brand_slug(&db, "neon", "authored-test")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.body_markdown.as_deref(), Some("The **article**."));

            let mut planned = post.clone();
            planned["post_source"]["slug"] = json!("planned-article");
            planned["post_source"]["publish_at"] = json!(Utc::now() + chrono::Duration::days(1));
            planned["post_source"]["status"] = json!("draft");
            let drafted = app
                .clone()
                .oneshot(request(&owner, &planned))
                .await
                .unwrap();
            assert_eq!(drafted.status(), StatusCode::CREATED);
            let draft = body(drafted).await;
            assert_eq!(draft["status"], "draft");

            planned["post_source"]["status"] = json!("scheduled");
            let scheduled = app
                .clone()
                .oneshot(request(&owner, &planned))
                .await
                .unwrap();
            assert_eq!(scheduled.status(), StatusCode::OK);
            let schedule = body(scheduled).await;
            assert_eq!(schedule["status"], "scheduled");
            assert_eq!(schedule["post_id"], draft["post_id"]);

            post["post_source"]["social_links"] = json!([{
                "provider":"facebook", "account":"sample", "post_id":"1",
                "permalink":"https://www.facebook.com/sample/posts/1"
            }]);
            let refused_link = app.oneshot(request(&owner, &post)).await.unwrap();
            assert_eq!(refused_link.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(store::social_publications::for_posts(&db, &[row.id])
                .await
                .unwrap()
                .is_empty());
            assert!(store::posts::find_by_id(&db, row.id)
                .await
                .unwrap()
                .unwrap()
                .social_links
                .is_empty());
        })
        .await;
    }

    #[test]
    fn website_schedule_preserves_selected_destinations_and_offset() {
        let input: SchedulePost = serde_json::from_value(json!({
            "brand":"example", "slug":"legacy", "title":"Legacy",
            "description":"Approved caption", "body_markdown":"Approved article",
            "publish_at":"2030-10-19T09:00:00-05:00", "video_asset":"img/example/legacy.mp4",
            "tiktok_ai_generated":"false", "facebook":"page-approved", "instagram":"", "tiktok":"creator-approved"
        })).unwrap();
        let input = input.into_publish().unwrap();
        assert_eq!(
            input.publish_at.unwrap().to_rfc3339(),
            "2030-10-19T14:00:00+00:00"
        );
        assert_eq!(
            input.providers,
            vec![SocialProvider::Facebook, SocialProvider::Tiktok]
        );
        assert_eq!(input.account_ids.get("facebook").unwrap(), "page-approved");
        assert!(!input.account_ids.contains_key("instagram"));
        assert_eq!(input.tiktok_ai_generated, Some(false));
    }

    #[test]
    fn website_schedule_preserves_long_provider_captions_and_refused_copy() {
        let caption = format!(
            "{}\n\nFinal line 🌿.",
            "Synthetic approved caption. ".repeat(12)
        );
        let form_caption = caption.replace('\n', "\r\n");
        let form: SchedulePost = serde_json::from_value(json!({
            "brand":"example", "slug":"example", "title":"Example",
            "description":"Short website summary", "body_markdown":"Article",
            "publish_at":"2030-10-25T13:11:00Z", "video_asset":"", "tiktok_ai_generated":"",
            "facebook_caption":caption, "instagram_caption":caption,
            "threads_caption":"", "youtube_caption":"Video caption",
            "tiktok_caption":form_caption, "linkedin_caption":caption,
            "x_caption":"Short exact copy for X"
        }))
        .unwrap();
        let html = schedule_refusal(&form, "Connect an account");
        assert!(html.contains(&caption));
        assert!(html.contains("name=\"instagram_caption\""));
        let input = form.into_publish().unwrap();
        assert_eq!(input.facebook_caption.as_deref(), Some(caption.as_str()));
        assert_eq!(input.instagram_caption.as_deref(), Some(caption.as_str()));
        assert_eq!(input.threads_caption, None);
        assert_eq!(input.youtube_caption.as_deref(), Some("Video caption"));
        assert_eq!(input.description, "Short website summary");
        assert_eq!(input.tiktok_caption.as_deref(), Some(caption.as_str()));
        assert_eq!(input.linkedin_caption.as_deref(), Some(caption.as_str()));
        assert_eq!(input.x_caption.as_deref(), Some("Short exact copy for X"));
        for name in ["tiktok_caption", "linkedin_caption", "x_caption"] {
            assert!(html.contains(&format!("name=\"{name}\"")));
        }
    }

    #[test]
    fn refused_website_schedule_keeps_copy_and_escapes_markup() {
        let input: SchedulePost = serde_json::from_value(json!({
            "_csrf":"csrf-safe", "brand":"example", "slug":"legacy", "title":"Legacy",
            "description":"A caption", "body_markdown":"Article & family </textarea><script>bad()</script>",
            "publish_at":"", "video_asset":"", "tiktok_ai_generated":"false", "facebook":"approved-page"
        })).unwrap();
        let html = schedule_refusal(&input, "Choose a destination");
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;/textarea>&lt;script>"));
        assert!(html.contains("Article &amp; family"));
        assert!(html.contains("csrf-safe"));
        assert!(html.contains("approved-page"));
        assert!(html.contains("Choose a destination"));
    }

    #[test]
    fn website_schedule_rejects_an_ambiguous_local_time() {
        let input: SchedulePost = serde_json::from_value(json!({
            "brand":"example", "slug":"legacy", "title":"Legacy",
            "description":"Caption", "body_markdown":"Article", "publish_at":"2030-10-19T09:00",
            "video_asset":"", "tiktok_ai_generated":""
        }))
        .unwrap();
        assert!(matches!(input.into_publish(), Err(BlogError::Invalid(_))));
    }

    #[test]
    fn publication_errors_keep_actionable_http_statuses() {
        for (error, expected) in [
            (
                BlogError::Invalid("wrong account".into()),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                BlogError::AlreadyPublic(uuid::Uuid::now_v7()),
                StatusCode::CONFLICT,
            ),
            (BlogError::Unavailable, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            assert_eq!(error.into_response().status(), expected);
        }
    }
}
