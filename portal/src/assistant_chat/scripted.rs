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
            Some(Turn::Result { .. }) => Step::Done("A **Matter** is a legal engagement.".into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn result(tool_name: &str, content: Value) -> Turn {
        Turn::Result {
            call_id: String::new(),
            tool_name: tool_name.into(),
            content,
        }
    }

    #[tokio::test]
    async fn the_captured_provider_answers_from_the_tool_it_asked_for() {
        let glossary = Step::Call(RoutedCall::named(
            "glossary_show",
            json!({"term": "Matter"}),
        ));
        let asked = Scripted.next_step(&[], &[]).await.unwrap();
        assert_eq!(asked, glossary);
        let asked = Scripted
            .next_step(&[Turn::User("What is a Matter?".into())], &[])
            .await
            .unwrap();
        assert_eq!(asked, glossary);
        let defined = Scripted
            .next_step(&[result("glossary_show", json!({}))], &[])
            .await
            .unwrap();
        assert_eq!(
            defined,
            Step::Done("A **Matter** is a legal engagement.".into())
        );

        let (listing, usage) = Scripted
            .measured_step(&[Turn::User("List my Projects".into())], &[])
            .await
            .unwrap();
        assert_eq!(
            listing,
            Step::Call(RoutedCall::named("list_projects", json!({})))
        );
        assert_eq!((usage.input, usage.output), (Some(23), Some(7)));
        let listed = json!({"content": [{"text": "Cruller v. Prine"}]});
        let named = Scripted
            .next_step(&[result("list_projects", listed)], &[])
            .await
            .unwrap();
        assert_eq!(named, Step::Done("Cruller v. Prine".into()));

        let pricing = Scripted.chat_pricing(&[], &[], "").unwrap();
        assert_eq!(pricing.max_output_tokens, 4_096);
    }
}
