//! A captured provider for seeded local development.
use serde_json::{json, Value};

use crate::agent_router::{
    AgentRouter, ChatPricing, RoutedCall, RouterError, Step, TokenUsage, Turn,
};

pub(super) struct Scripted;

pub(super) fn captures_locally() -> bool {
    matches!(
        store::DeploymentEnvironment::from_env(),
        Ok(store::DeploymentEnvironment::Dev)
    ) && std::env::var("NAVIGATOR_EMAIL_BACKEND").as_deref() == Ok("capturing")
        && !std::env::var(store::config::NAVIGATOR_STAGING).is_ok_and(|value| value == "true")
        && store::config::sample_matters(store::DeploymentEnvironment::Dev) == Ok(true)
}

#[async_trait::async_trait]
impl AgentRouter for Scripted {
    fn chat_pricing(&self, _: &[Turn], _: &[Value], _: &str) -> Option<ChatPricing<'_>> {
        Some(ChatPricing {
            model: gateway::rates::SONNET_5_5,
            location: "global",
            input_bytes: 2_000,
            max_output_tokens: 4_096,
        })
    }

    async fn next_step(&self, history: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
        let step = match history.last() {
            Some(Turn::Result {
                tool_name, content, ..
            }) if tool_name == "list_projects" => {
                let title = content["content"][0]["text"].as_str().unwrap_or_default();
                Step::Done(title.to_owned())
            }
            Some(Turn::Result { .. }) => Step::Done("A Matter is a legal engagement.".into()),
            Some(Turn::User(prompt)) if prompt.contains("Projects") => {
                Step::Call(RoutedCall::named("list_projects", json!({})))
            }
            _ => Step::Call(RoutedCall::named(
                "glossary_show",
                json!({"term": "Matter"}),
            )),
        };
        Ok(step)
    }

    async fn measured_step(
        &self,
        history: &[Turn],
        tools: &[Value],
    ) -> Result<(Step, TokenUsage), RouterError> {
        Ok((
            self.next_step(history, tools).await?,
            TokenUsage {
                input: Some(23),
                output: Some(7),
                ..TokenUsage::default()
            },
        ))
    }
}
