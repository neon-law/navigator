//! Claude Sonnet on GCP Vertex AI — the production [`ModelProvider`].
//!
//! Vertex exposes Anthropic's Messages API on the Agent Platform
//! `:rawPredict` endpoint: the model id rides the URL (never the body),
//! the body is the Anthropic Messages payload carrying
//! `"anthropic_version": "vertex-2023-10-16"`, and auth is a GCP bearer
//! token over Application Default Credentials — Workload Identity in
//! production. Skills render into the `system` block; Navigator MCP tool
//! specs render into the `tools` array. The API shape is Anthropic's
//! "Claude on Vertex AI" documentation; prices come from the dated
//! [`crate::rates::RATE_TABLE`] for the configured model and location.
//!
//! The provider executes no tools: when the model answers with a
//! `tool_use` block the calls are surfaced on the completion's
//! `tool_calls` for the sandbox session loop to execute — dropping one
//! would lie about the exchange, and executing MCP tools inside the
//! completion loop is the session's job, not the provider's. There is no
//! retry policy here either: a failed completion returns `Err` with no
//! usage, and the metered session decides what a retry costs.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use serde::Deserialize;

use crate::{CompletionRequest, CompletionResult, ModelProvider, RateRow, Role};

/// Supplies a bearer token for the Vertex AI REST API. Production mints
/// it from Application Default Credentials; tests inject a static one.
#[async_trait]
pub trait TokenProvider: Send + Sync {
    async fn token(&self) -> Result<String>;
}

/// Always returns the same string. Test-only.
pub struct StaticToken(pub String);

#[async_trait]
impl TokenProvider for StaticToken {
    async fn token(&self) -> Result<String> {
        Ok(self.0.clone())
    }
}

/// Application Default Credentials → Workload Identity in production.
/// Honors `GATEWAY_FAKE_TOKEN` for local runs without ADC, mirroring
/// `billing`'s `BILLING_FAKE_TOKEN`.
///
/// # Errors
/// Errors when ADC cannot be acquired (no workload identity, no
/// `GOOGLE_APPLICATION_CREDENTIALS`, no gcloud user credentials).
pub async fn adc_token_provider() -> Result<Arc<dyn TokenProvider>> {
    if std::env::var_os("GATEWAY_FAKE_TOKEN").is_some() {
        return Ok(Arc::new(StaticToken("unused".into())));
    }
    Ok(Arc::new(AdcToken::new().await?))
}

struct AdcToken {
    source: Arc<dyn google_cloud_token::TokenSource>,
}

impl AdcToken {
    async fn new() -> Result<Self> {
        let scopes: [&str; 1] = ["https://www.googleapis.com/auth/cloud-platform"];
        let config = google_cloud_auth::project::Config::default().with_scopes(&scopes);
        let provider = google_cloud_auth::token::DefaultTokenSourceProvider::new(config)
            .await
            .context("acquire Application Default Credentials for Vertex AI")?;
        Ok(Self {
            source: google_cloud_token::TokenSourceProvider::token_source(&provider),
        })
    }
}

#[async_trait]
impl TokenProvider for AdcToken {
    async fn token(&self) -> Result<String> {
        let raw = self
            .source
            .token()
            .await
            .map_err(|e| anyhow::anyhow!("ADC token: {e}"))?;
        Ok(raw.strip_prefix("Bearer ").unwrap_or(&raw).to_string())
    }
}

/// Claude on Vertex AI at one location. Construct with
/// [`VertexProvider::new`], which refuses a model or location the rate table
/// does not list; tests point [`VertexProvider::with_endpoint_base`] at a
/// mock server.
pub struct VertexProvider {
    /// GCP project that bills the completions.
    project: String,
    /// Endpoint location as it appears in the resource path: `global`, or
    /// a multi-region such as `us`, which also selects the host.
    location: String,
    /// Anthropic model id on the Vertex partner-model catalog.
    model_id: String,
    /// Completion budget the gateway asks for; the sandbox conversation
    /// is short-form drafting and research, not book-length generation.
    max_tokens: u32,
    token: Arc<dyn TokenProvider>,
    http: reqwest::Client,
    /// Host root of the Agent Platform API. Overridable for mock-HTTP
    /// tests and for an egress proxy in front of VPC Service Controls.
    endpoint_base: String,
}

/// The completion budget every provider asks for, in output tokens.
pub const MAX_TOKENS: u32 = 4_096;

/// The API host that serves `location`: the global host, a multi-region's
/// regional-endpoint host, or a region's own host.
fn host_for(location: &str) -> String {
    match location {
        "global" => "https://aiplatform.googleapis.com".into(),
        "us" | "eu" => format!("https://aiplatform.{location}.rep.googleapis.com"),
        region => format!("https://{region}-aiplatform.googleapis.com"),
    }
}

impl VertexProvider {
    /// A provider for `model_id` at `location`, asking for [`MAX_TOKENS`].
    ///
    /// # Errors
    ///
    /// Refuses a model or location with no row in the rate table today.
    pub fn new(
        project: impl Into<String>,
        model_id: impl Into<String>,
        location: impl Into<String>,
        token: Arc<dyn TokenProvider>,
    ) -> Result<Self> {
        let (model_id, location) = (model_id.into(), location.into());
        crate::rates::resolve(&model_id, &location, chrono::Utc::now())?;
        Ok(Self {
            project: project.into(),
            endpoint_base: host_for(&location),
            location,
            model_id,
            max_tokens: MAX_TOKENS,
            token,
            http: reqwest::Client::builder()
                // A hung completion must not hang a subscriber's session;
                // the wire calls a single `rawPredict` exchange.
                .timeout(Duration::from_secs(120))
                .build()
                .expect("reqwest client with rustls tls builds"),
        })
    }

    /// Override the API host root — a mock server in tests, or an egress
    /// proxy where VPC Service Controls front the network.
    #[must_use]
    pub fn with_endpoint_base(mut self, endpoint_base: impl Into<String>) -> Self {
        self.endpoint_base = endpoint_base.into();
        self
    }

    /// The `:rawPredict` URL for one completion. The model id rides the
    /// URL; the body never names it.
    #[must_use]
    pub fn endpoint_url(&self) -> String {
        format!(
            "{}/v1/projects/{}/locations/{}/publishers/anthropic/models/{}:rawPredict",
            self.endpoint_base, self.project, self.location, self.model_id
        )
    }

    /// The Anthropic Messages payload for a sandbox completion: the
    /// pinned `anthropic_version`, the completion budget, the
    /// conversation, the rendered skills as `system`, and the tool
    /// catalog. Pure — unit-tested without a network.
    #[must_use]
    pub fn build_request_body(&self, req: &CompletionRequest) -> serde_json::Value {
        let messages: Vec<serde_json::Value> = req
            .messages
            .iter()
            .map(|m| {
                serde_json::json!({
                    "role": match m.role {
                        Role::User => "user",
                        Role::Assistant => "assistant",
                    },
                    "content": m.content,
                })
            })
            .collect();
        let mut body = serde_json::json!({
            "anthropic_version": "vertex-2023-10-16",
            "max_tokens": self.max_tokens,
            "messages": messages,
        });
        let skills = sandbox_skills::render_system_context(&req.active_skills);
        let system = [req.system.as_str(), skills.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !system.is_empty() {
            body["system"] = serde_json::Value::String(system);
        }
        if !req.tools.is_empty() {
            body["tools"] = serde_json::json!(req
                .tools
                .iter()
                .map(|t| serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.input_schema,
                }))
                .collect::<Vec<_>>());
        }
        body
    }

    /// Split a Vertex reply into its reply text and its tool calls. Text
    /// blocks concatenate in order; `tool_use` blocks surface as
    /// [`crate::ToolCall`]s for the session loop to execute.
    fn reply_parts(content: &[VertexContentBlock]) -> Result<(String, Vec<crate::ToolCall>)> {
        let text: String = content
            .iter()
            .filter(|b| b.kind == "text")
            .filter_map(|b| b.text.as_deref())
            .collect::<Vec<_>>()
            .join("");
        let tool_calls: Vec<crate::ToolCall> = content
            .iter()
            .filter(|b| b.kind == "tool_use")
            .filter_map(|b| {
                b.name.clone().map(|name| crate::ToolCall {
                    id: b.id.clone().unwrap_or_default(),
                    name,
                    input: b.input.clone().unwrap_or(serde_json::Value::Null),
                })
            })
            .collect();
        if text.is_empty() && tool_calls.is_empty() {
            bail!("vertex response carried no text content and no tool calls");
        }
        Ok((text, tool_calls))
    }
}

/// One content block of a Vertex reply. Anthropic names the kind field
/// `type`, which is reserved in Rust. Text blocks carry a payload in
/// `text`; `tool_use` blocks name the catalog tool in `name` and carry
/// the call's arguments in `input`.
#[derive(Debug, Deserialize)]
struct VertexContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    input: Option<serde_json::Value>,
}

/// Token usage as the provider reports it. Input and output are required —
/// a response without them fails the completion rather than inventing a
/// zero (billing a silent zero is how a meter stops being honest). Cache
/// counters are absent when nothing was cached and default to zero.
#[derive(Debug, Deserialize)]
struct VertexUsage {
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    /// The split of cache writes by lifetime, when the provider reports it.
    #[serde(default)]
    cache_creation: Option<VertexCacheCreation>,
}

#[derive(Debug, Deserialize)]
struct VertexCacheCreation {
    #[serde(default)]
    ephemeral_1h_input_tokens: u64,
}

impl VertexUsage {
    /// Cache writes as (five-minute, one-hour). Writes the provider does not
    /// split are five-minute writes, the API's default lifetime.
    fn cache_writes(&self) -> (u64, u64) {
        let hour = self
            .cache_creation
            .as_ref()
            .map_or(0, |split| split.ephemeral_1h_input_tokens)
            .min(self.cache_creation_input_tokens);
        (self.cache_creation_input_tokens - hour, hour)
    }
}

#[derive(Debug, Deserialize)]
struct VertexResponse {
    content: Vec<VertexContentBlock>,
    usage: VertexUsage,
}

#[async_trait]
impl ModelProvider for VertexProvider {
    async fn complete(&self, req: CompletionRequest) -> Result<CompletionResult> {
        if req.messages.is_empty() {
            bail!("a completion needs a conversation; the request carried none");
        }
        let body = self.build_request_body(&req);
        let token = self
            .token
            .token()
            .await
            .context("mint Vertex AI bearer token")?;
        let response = self
            .http
            .post(self.endpoint_url())
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .context("vertex rawPredict request")?;
        let status = response.status();
        if !status.is_success() {
            bail!("vertex rawPredict returned {status}");
        }
        let body = response.text().await.context("read vertex response body")?;
        let parsed: VertexResponse = serde_json::from_str(&body).map_err(|error| {
            anyhow::anyhow!(
                "parse vertex response at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        let (content, tool_calls) = VertexProvider::reply_parts(&parsed.content)?;
        let (five_minute, one_hour) = parsed.usage.cache_writes();
        let mut result = CompletionResult {
            messages: Vec::new(),
            tool_calls,
            input_tokens: parsed.usage.input_tokens,
            output_tokens: parsed.usage.output_tokens,
            cache_write_5m_tokens: five_minute,
            cache_write_1h_tokens: one_hour,
            cache_read_tokens: parsed.usage.cache_read_input_tokens,
        };
        // A tool-call-only reply carries no text: sending an empty
        // assistant turn would ask the next request to quote nothing.
        if !content.is_empty() {
            result.messages.push(crate::Message {
                role: Role::Assistant,
                content,
            });
        }
        Ok(result)
    }

    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn rates(&self) -> RateRow {
        // The constructor proved a row exists, and rows are never removed.
        crate::rates::resolve(&self.model_id, &self.location, chrono::Utc::now())
            .expect("the constructor resolved this model and location")
    }
}

#[cfg(test)]
mod tests {
    use super::{StaticToken, VertexProvider};
    use crate::{CompletionRequest, Message, ModelProvider, Role, SkillId};

    use serde_json::json;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn provider_at(location: &str) -> anyhow::Result<VertexProvider> {
        VertexProvider::new(
            "example-project",
            crate::rates::SONNET_5_5,
            location,
            std::sync::Arc::new(StaticToken("test-token".into())),
        )
    }

    fn a_provider(base: String) -> VertexProvider {
        provider_at("global").unwrap().with_endpoint_base(base)
    }

    fn a_request() -> CompletionRequest {
        CompletionRequest {
            messages: vec![Message {
                role: Role::User,
                content: "Can my landlord raise rent mid-lease?".into(),
            }],
            ..CompletionRequest::default()
        }
    }

    fn a_reply() -> serde_json::Value {
        json!({
            "content": [{"type": "text", "text": "Generally no — the fixed term binds both parties."}],
            "usage": {"input_tokens": 12, "output_tokens": 34}
        })
    }

    #[tokio::test]
    async fn the_completion_posts_an_anthropic_messages_payload_and_maps_the_reply() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/v1/projects/example-project/locations/global/publishers/anthropic/models/claude-sonnet-5-5:rawPredict",
            ))
            .and(body_string_contains("vertex-2023-10-16"))
            .respond_with(ResponseTemplate::new(200).set_body_json(a_reply()))
            .expect(1)
            .mount(&server)
            .await;

        let request = CompletionRequest {
            active_skills: vec![SkillId::new("draft")],
            tools: vec![crate::ToolSpec {
                name: "search_case_law".into(),
                description: "Search case law".into(),
                input_schema: json!({"type": "object", "properties": {}}),
            }],
            ..a_request()
        };

        let result = a_provider(server.uri()).complete(request).await.unwrap();
        assert_eq!(
            result.messages,
            vec![Message {
                role: Role::Assistant,
                content: "Generally no — the fixed term binds both parties.".into(),
            }]
        );
        assert_eq!(result.input_tokens, 12);
        assert_eq!(result.output_tokens, 34);
        // 12 in / 34 out at the global Sonnet rates is 364 micros, which
        // rounds up to the Sandbox meter's minimum, one cent.
        let provider = provider_at("global").unwrap();
        assert_eq!(provider.price_micros(&result), 364);
        assert_eq!(provider.price_cents(&result), 1);
    }

    #[tokio::test]
    async fn cache_counters_are_parsed_and_split_by_lifetime() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "content": [{"type": "text", "text": "From the order."}],
                "usage": {
                    "input_tokens": 1_000,
                    "output_tokens": 300,
                    "cache_creation_input_tokens": 700,
                    "cache_read_input_tokens": 2_000,
                    "cache_creation": {"ephemeral_5m_input_tokens": 500, "ephemeral_1h_input_tokens": 200}
                }
            })))
            .mount(&server)
            .await;
        let result = a_provider(server.uri())
            .complete(a_request())
            .await
            .unwrap();
        assert_eq!(
            (
                result.cache_write_5m_tokens,
                result.cache_write_1h_tokens,
                result.cache_read_tokens
            ),
            (500, 200, 2_000)
        );
    }

    #[test]
    fn the_workspace_provider_targets_the_us_multi_region_endpoint() {
        assert_eq!(
            provider_at("us").unwrap().endpoint_url(),
            "https://aiplatform.us.rep.googleapis.com/v1/projects/example-project/locations/us/publishers/anthropic/models/claude-sonnet-5-5:rawPredict"
        );
        assert_eq!(provider_at("us").unwrap().rates().rates.input, 2_200_000);
    }

    #[test]
    fn an_unlisted_model_or_location_refuses_to_construct() {
        assert!(provider_at("eu").is_err());
        assert!(provider_at("us-east5").is_err());
        assert!(VertexProvider::new(
            "example-project",
            "claude-unlisted",
            "us",
            std::sync::Arc::new(StaticToken("t".into())),
        )
        .is_err());
    }

    #[tokio::test]
    async fn the_wire_request_carries_skills_system_tools_and_mapped_roles() {
        let server = MockServer::start().await;
        let request = CompletionRequest {
            system: String::new(),
            messages: vec![
                Message {
                    role: Role::User,
                    content: "Draft a demand letter.".into(),
                },
                Message {
                    role: Role::Assistant,
                    content: "Here is a first draft.".into(),
                },
                Message {
                    role: Role::User,
                    content: "Make it firmer.".into(),
                },
            ],
            active_skills: vec![SkillId::new("draft")],
            tools: vec![crate::ToolSpec {
                name: "search_legal_aid".into(),
                description: "Search legal aid resources".into(),
                input_schema: json!({"type": "object"}),
            }],
        };

        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(a_reply()))
            .expect(1)
            .mount(&server)
            .await;

        let provider = a_provider(server.uri());
        provider.complete(request).await.unwrap();

        let sent = &server.received_requests().await.unwrap()[0];
        let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(body["anthropic_version"], "vertex-2023-10-16");
        assert_eq!(body["max_tokens"], 4_096);
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], "Draft a demand letter.");
        assert_eq!(body["messages"][1]["role"], "assistant");
        assert_eq!(body["messages"][2]["role"], "user");
        // The `draft` skill renders through the sandbox-skills catalog:
        // the vendored markdown, wrapped with the skill's header.
        assert!(body["system"]
            .as_str()
            .unwrap()
            .starts_with("# Legal Sandbox skill: "));
        assert_eq!(body["tools"][0]["name"], "search_legal_aid");
        assert_eq!(body["tools"][0]["input_schema"], json!({"type": "object"}));
        assert_eq!(sent.headers["authorization"], "Bearer test-token");
        assert!(sent.url.as_str().ends_with(":rawPredict"));
        // The model id rides the URL, never the body.
        assert!(body.get("model").is_none());
    }

    #[tokio::test]
    async fn a_session_without_resolvable_skills_omits_the_system_block() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(a_reply()))
            .mount(&server)
            .await;
        // The skill id resolves against the sandbox-skills catalog — an
        // unknown id degrades to no system block, never an error.
        let request = CompletionRequest {
            active_skills: vec![SkillId::new("no-such-skill")],
            ..a_request()
        };
        a_provider(server.uri()).complete(request).await.unwrap();

        let sent = &server.received_requests().await.unwrap()[0];
        let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
        assert!(body.get("system").is_none());
    }

    #[tokio::test]
    async fn session_instructions_alone_become_the_system_block() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(a_reply()))
            .mount(&server)
            .await;
        let request = CompletionRequest {
            system: "Answer from the matter's documents.".into(),
            ..a_request()
        };
        a_provider(server.uri()).complete(request).await.unwrap();

        let sent = &server.received_requests().await.unwrap()[0];
        let body: serde_json::Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(body["system"], "Answer from the matter's documents.");
    }

    #[tokio::test]
    async fn a_non_2xx_from_vertex_is_an_error_that_names_the_status() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(429).set_body_string(r#"{"error": "quota exceeded"}"#),
            )
            .mount(&server)
            .await;

        let error = a_provider(server.uri())
            .complete(a_request())
            .await
            .expect_err("a 429 fails the completion");
        assert!(error.to_string().contains("429"));
        assert!(!format!("{error:#}").contains("quota exceeded"));
    }

    #[tokio::test]
    async fn invalid_response_errors_do_not_disclose_provider_content() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "content": [{"type": "text", "text": "synthetic-sensitive-response"}],
                "usage": {"input_tokens": "synthetic-sensitive-response", "output_tokens": 1}
            })))
            .mount(&server)
            .await;

        let error = a_provider(server.uri())
            .complete(a_request())
            .await
            .expect_err("invalid usage fails the completion");
        assert!(error.to_string().contains("parse vertex response"));
        assert!(!format!("{error:#}").contains("synthetic-sensitive-response"));
    }

    #[tokio::test]
    async fn a_tool_use_reply_is_surfaced_not_dropped() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "content": [{
                    "type": "tool_use",
                    "id": "toolu_1",
                    "name": "search_case_law",
                    "input": {"query": "rent increase mid-lease"}
                }],
                "usage": {"input_tokens": 10, "output_tokens": 20}
            })))
            .mount(&server)
            .await;

        let result = a_provider(server.uri())
            .complete(a_request())
            .await
            .expect("a tool_use reply is surfaced, not dropped");
        assert_eq!(
            result.tool_calls,
            vec![crate::ToolCall {
                id: "toolu_1".into(),
                name: "search_case_law".into(),
                input: json!({"query": "rent increase mid-lease"}),
            }]
        );
        // No text block beside the call, so no empty assistant turn.
        assert!(result.messages.is_empty());
        assert_eq!(result.input_tokens, 10);
        assert_eq!(result.output_tokens, 20);
    }

    #[tokio::test]
    async fn an_empty_reply_is_refused_and_names_no_provider_content() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "content": [{"type": "text", "text": ""}],
                "usage": {"input_tokens": 1, "output_tokens": 0}
            })))
            .mount(&server)
            .await;
        let provider = a_provider(server.uri());
        assert_eq!(provider.model_id(), crate::rates::SONNET_5_5);
        let error = provider.complete(a_request()).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("no text content and no tool calls"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn a_mixed_text_and_tool_use_reply_carries_both() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "content": [
                    {"type": "text", "text": "Let me look that up."},
                    {
                        "type": "tool_use",
                        "id": "toolu_2",
                        "name": "search_legal_aid",
                        "input": {"query": "eviction help Nevada"}
                    }
                ],
                "usage": {"input_tokens": 8, "output_tokens": 16}
            })))
            .mount(&server)
            .await;

        let result = a_provider(server.uri())
            .complete(a_request())
            .await
            .expect("text and tool calls coexist");
        assert_eq!(
            result.messages,
            vec![Message {
                role: Role::Assistant,
                content: "Let me look that up.".into(),
            }]
        );
        assert_eq!(result.tool_calls.len(), 1);
        assert_eq!(result.tool_calls[0].name, "search_legal_aid");
    }

    #[test]
    fn the_global_endpoint_url_pins_project_location_and_model() {
        assert_eq!(
            provider_at("global").unwrap().endpoint_url(),
            "https://aiplatform.googleapis.com/v1/projects/example-project/locations/global/publishers/anthropic/models/claude-sonnet-5-5:rawPredict"
        );
        assert_eq!(
            super::host_for("us-east5"),
            "https://us-east5-aiplatform.googleapis.com"
        );
    }

    /// Application Default Credentials naming a loopback token exchange.
    fn exchange_credentials(directory: &std::path::Path, server: &MockServer) {
        let subject = directory.join("subject");
        std::fs::write(&subject, "synthetic-subject").unwrap();
        let credentials = directory.join("credentials.json");
        std::fs::write(
            &credentials,
            json!({
                "type": "external_account",
                "audience": "identitynamespace:synthetic-pool:synthetic-provider",
                "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
                "token_url": format!("{}/exchange", server.uri()),
                "credential_source": {"file": subject, "format": {"type": "text"}}
            })
            .to_string(),
        )
        .unwrap();
        std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS", credentials);
    }

    #[tokio::test]
    async fn vertex_bearer_comes_from_the_ambient_credentials() {
        std::env::remove_var("GATEWAY_FAKE_TOKEN");
        let server = MockServer::start().await;
        let directory = std::env::temp_dir().join(format!("gateway-adc-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&directory).unwrap();
        exchange_credentials(&directory, &server);
        Mock::given(method("POST"))
            .and(path("/exchange"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "synthetic-bearer", "token_type": "Bearer", "expires_in": 3600
            })))
            .mount(&server)
            .await;
        let provider = super::adc_token_provider().await.unwrap();
        assert_eq!(provider.token().await.unwrap(), "synthetic-bearer");

        // A credential that stops being honored is an error, never a stale or empty bearer.
        server.reset().await;
        Mock::given(method("POST"))
            .and(path("/exchange"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "access_token": "synthetic-bearer", "token_type": "Bearer", "expires_in": 0
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let expiring = super::adc_token_provider().await.unwrap();
        assert!(expiring.token().await.is_err());

        std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS", directory.join("absent"));
        assert!(super::adc_token_provider().await.is_err());
        std::env::set_var("GATEWAY_FAKE_TOKEN", "1");
        let local = super::adc_token_provider().await.unwrap();
        assert_eq!(local.token().await.unwrap(), "unused");
        std::env::remove_var("GATEWAY_FAKE_TOKEN");
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
