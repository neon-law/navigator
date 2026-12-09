//! Model-provider seam for the [Legal Sandbox](https://www.neonlaw.com/glossary/legal-sandbox).
//!
//! The sandbox owes every Delete Your Data subscriber $5 of metered model usage a
//! month, priced à la carte beyond the credit. Metering that honestly
//! needs one contract every backend answers, regardless of who serves the
//! tokens — that is [`ModelProvider`]. The shipped backends:
//!
//! - [`VertexProvider`] — Claude Sonnet on GCP Vertex AI, the production
//!   backend (production auth is Application Default Credentials →
//!   Workload Identity).
//! - [`StubModelProvider`] — a deterministic in-process stub for dev and
//!   tests, following the `billing` crate's stub pattern: fixed token
//!   counts, an injectable failure mode, and every call recorded so tests
//!   can assert the exchange.
//!
//! A zero-cloud local backend (Ollama serving open weights) is planned
//! behind the same trait; the trait, not the backend list, is the
//! contract the meter and the sandbox session build on.
//!
//! Session skills are the [Sandbox Skill](https://www.neonlaw.com/glossary/sandbox-skill)
//! catalog: the gateway renders each requested skill's vendored
//! instructions into the system context through the `sandbox-skills`
//! crate and re-exports [`render_system_context`] and [`SkillId`] so
//! callers need only this crate.
//!
//! Two house rules shape the types:
//!
//! - **Costs are integers, never floats** — rates are USD micros per
//!   million tokens from the dated [`rates::RATE_TABLE`], a completion's
//!   cost rounds up once to the whole micro, and
//!   [`ModelProvider::price_cents`] rounds that up to the cent for the
//!   Sandbox Usage ledger.
//! - **No identity in the payload** — a request carries the sanitized
//!   conversation, the session's skills, and the tool catalog, and
//!   nothing else. Sanitization is the caller's job (the sandbox session
//!   owns it); the gateway never receives a person id to leak.

pub mod metered;
pub mod rates;
pub mod stub;
pub mod vertex;

pub use metered::{MeteredError, MeteredOutcome, MeteredSession, StoreLedger, UsageLedger};
pub use rates::{MicroRates, RateRow, UnlistedRate};
pub use stub::StubModelProvider;
pub use vertex::{adc_token_provider, StaticToken, TokenProvider, VertexProvider};

pub use sandbox_skills::{catalog, render_system_context, resolve_workspace, SkillId};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Who authored a [`Message`] in a sandbox exchange. The two visible
/// kinds of an [Assistant Turn](https://www.neonlaw.com/glossary/assistant-turn)
/// — a subscriber's prompt and the assistant's reply; tool calls and
/// their results are the session loop's records, not gateway messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

/// One message of a sandbox conversation: a [`Role`] and its plain text.
/// The gateway transports text; richer content (tool calls, citations) is
/// the session layer's business and stays out of the seam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
}

/// One tool the model may call — a Navigator MCP catalog entry: its name,
/// what it does, and the JSON Schema of its input. Rendered into the
/// model request; executing what the model asks for is the sandbox
/// session loop's job, not the gateway's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// One sandbox completion request: the subscriber-visible conversation
/// history (already sanitized — no identifiers beyond the session's own
/// person id), the skills loaded for this session, and the tools the
/// model may call. Serializable so the session can journal what it asked
/// for.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletionRequest {
    /// Session instructions placed ahead of the rendered skills in the
    /// system context. Empty for a session that has none.
    #[serde(default)]
    pub system: String,
    pub messages: Vec<Message>,
    pub active_skills: Vec<SkillId>,
    pub tools: Vec<ToolSpec>,
}

/// One tool call the model asked for: which catalog tool, its input,
/// and the provider's call id. The gateway only surfaces it — executing
/// the call is the sandbox session loop's job (the tool entries are
/// read-only Navigator MCP search tools, executed behind the session's
/// authorization). Serializable so the transcript can pair the call to
/// its result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The provider's id for this call — the transcript pairs a `tool_use`
    /// block to the `tool_result` that answers it by this id.
    pub id: String,
    /// The catalog tool's name, e.g. `search_case_law`.
    pub name: String,
    /// The call's arguments, as the model produced them.
    pub input: serde_json::Value,
}

/// One sandbox completion: what the model replied plus the usage it
/// reported, in tokens. A reply may ask for tool calls instead of (or
/// alongside) final text — [`ToolCall`]s surface here for the session
/// loop to execute and re-prompt with. A failed completion returns `Err`,
/// carries no usage, and is never priced. Serializable so the meter can
/// journal the usage it debits.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompletionResult {
    pub messages: Vec<Message>,
    /// Tool calls the model asked for, in the order it asked for them.
    /// Empty for a plain text reply.
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    /// Fresh input tokens, not counting cache writes or reads.
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_write_5m_tokens: u64,
    #[serde(default)]
    pub cache_write_1h_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
}

/// The seam that makes Vertex and local interchangeable: one sandbox
/// completion, priced from a dated [`RateRow`]. Backends are `Send + Sync`
/// so the portal can hold one behind an `Arc` and share it across sessions.
///
/// There is deliberately no retry policy on the trait: a provider that
/// fails returns `Err` and reports no usage, and the caller — the
/// metered sandbox session — decides what a retry costs.
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// Run one completion. `Ok` reports the usage the provider charged;
    /// `Err` is a failed completion and must never be billed.
    async fn complete(&self, req: CompletionRequest) -> anyhow::Result<CompletionResult>;

    /// The model this provider completes against, as its catalog names it.
    fn model_id(&self) -> &str;

    /// The rate row that prices a completion made now.
    fn rates(&self) -> RateRow;

    /// Cost of the reported usage in USD micros, rounded up once.
    fn price_micros(&self, usage: &CompletionResult) -> u64 {
        self.rates().cost_micros(usage)
    }

    /// Cost of the reported usage in integer cents, rounded up, for the
    /// Sandbox Usage ledger.
    fn price_cents(&self, usage: &CompletionResult) -> u64 {
        self.price_micros(usage).div_ceil(10_000)
    }
}

#[cfg(test)]
mod tests {
    use super::{CompletionRequest, CompletionResult, Message, Role, SkillId, ToolSpec};
    use serde_json::json;

    #[test]
    fn a_role_serializes_as_the_model_apis_lowercase_word() {
        assert_eq!(serde_json::to_value(Role::User).unwrap(), json!("user"));
        assert_eq!(
            serde_json::to_value(Role::Assistant).unwrap(),
            json!("assistant")
        );
    }

    #[test]
    fn a_request_and_result_round_trip_through_serde() {
        let request = CompletionRequest {
            system: String::new(),
            messages: vec![Message {
                role: Role::User,
                content: "Is my lease assignable?".into(),
            }],
            active_skills: vec![SkillId::new("drafting")],
            tools: vec![ToolSpec {
                name: "search_case_law".into(),
                description: "Search case law".into(),
                input_schema: json!({"type": "object"}),
            }],
        };
        let back: CompletionRequest =
            serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        assert_eq!(back, request);

        let result = CompletionResult {
            messages: vec![Message {
                role: Role::Assistant,
                content: "Generally, no — but check the clause.".into(),
            }],
            input_tokens: 12,
            output_tokens: 34,
            cache_read_tokens: 5,
            ..CompletionResult::default()
        };
        let back: CompletionResult =
            serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
        assert_eq!(back, result);
    }
}
