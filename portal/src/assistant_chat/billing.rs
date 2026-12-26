use std::collections::BTreeSet;
use std::sync::Mutex;

use chrono::Utc;
use serde_json::Value;
use store::application_store::ApplicationStore;
use store::postgres::PostgresDb;
use store::{daily_chat_allowance as allowance, workspace_credit};
use uuid::Uuid;

use crate::agent_router::{AgentRouter, RouterError, Step, TokenUsage, Turn};

const OUT_OF_CREDIT: &str = "Your Workspace Credit is too low for another request. \
    [Top up Workspace Credit](/portal/profile#workspace-credit) to continue.";
pub(super) const OUT_OF_ALLOWANCE: &str =
    "Your Daily Chat Allowance is too low for another request. It resets at midnight Pacific time.";

#[derive(Clone, Copy)]
pub(super) enum Payer {
    Client(Option<Uuid>),
    Firm(Uuid),
}

impl Payer {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Client(_) => "workspace_credit",
            Self::Firm(_) => "daily_chat_allowance",
        }
    }

    fn refusal(self) -> (Step, TokenUsage) {
        let message = match self {
            Self::Client(_) => OUT_OF_CREDIT,
            Self::Firm(_) => OUT_OF_ALLOWANCE,
        };
        (Step::Done(message.to_string()), TokenUsage::default())
    }
}

enum Reservation {
    Credit(workspace_credit::Reservation),
    Allowance(allowance::Reservation),
}

#[derive(Default)]
struct Totals {
    input: u64,
    output: u64,
    cache_write: u64,
    cache_read: u64,
    micros: i64,
    tools: BTreeSet<String>,
}

pub(super) struct MeteredRouter<'a> {
    pub(super) router: &'a dyn AgentRouter,
    pub(super) db: &'a ApplicationStore,
    pub(super) pg: &'a PostgresDb,
    pub(super) payer: Payer,
    firm: Uuid,
    system: &'a str,
    totals: Mutex<Totals>,
}

impl<'a> MeteredRouter<'a> {
    pub(super) fn new(
        router: &'a dyn AgentRouter,
        db: &'a ApplicationStore,
        pg: &'a PostgresDb,
        payer: Payer,
        firm: Uuid,
        system: &'a str,
    ) -> Self {
        Self {
            router,
            db,
            pg,
            payer,
            firm,
            system,
            totals: Mutex::default(),
        }
    }

    async fn reserve(&self, micros: i64) -> Result<Option<Reservation>, RouterError> {
        match self.payer {
            Payer::Client(Some(project)) => {
                match workspace_credit::reserve(
                    self.pg,
                    self.firm,
                    project,
                    micros,
                    &Uuid::now_v7().to_string(),
                )
                .await
                {
                    Ok(hold) => Ok(Some(Reservation::Credit(hold))),
                    Err(workspace_credit::CreditError::Insufficient { .. }) => Ok(None),
                    Err(_) => Err(billing_error()),
                }
            }
            Payer::Client(None) => Ok(None),
            Payer::Firm(person) => {
                allowance::reserve(self.pg, person, self.firm, micros, Utc::now())
                    .await
                    .map(|hold| hold.map(Reservation::Allowance))
                    .map_err(|_| billing_error())
            }
        }
    }

    async fn complete(&self, hold: &Reservation, cost: Option<i64>) -> Result<(), RouterError> {
        match (hold, cost) {
            (Reservation::Credit(hold), Some(cost)) => {
                workspace_credit::settle(self.db, self.pg, self.firm, hold, cost)
                    .await
                    .map_err(|_| billing_error())
            }
            (Reservation::Credit(hold), None) => {
                workspace_credit::release(self.pg, self.firm, hold)
                    .await
                    .map_err(|_| billing_error())
            }
            (Reservation::Allowance(hold), cost) => {
                allowance::settle(self.pg, hold, cost.unwrap_or(0))
                    .await
                    .map_err(|_| billing_error())
            }
        }
    }

    fn record(&self, step: &Step, usage: TokenUsage, micros: i64) {
        let mut totals = self
            .totals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        totals.input = totals.input.saturating_add(usage.input.unwrap_or_default());
        totals.output = totals
            .output
            .saturating_add(usage.output.unwrap_or_default());
        totals.cache_write = totals
            .cache_write
            .saturating_add(usage.cache_write_5m)
            .saturating_add(usage.cache_write_1h);
        totals.cache_read = totals.cache_read.saturating_add(usage.cache_read);
        totals.micros = totals.micros.saturating_add(micros);
        if let Step::Call(call) = step {
            let tool = if mcp::tools::is_known_tool(&call.tool_name) {
                call.tool_name.as_str()
            } else {
                "unknown"
            };
            totals.tools.insert(tool.to_owned());
        }
    }

    pub(super) fn record_totals(&self, span: &tracing::Span, elapsed: std::time::Duration) {
        let totals = self
            .totals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        span.record(
            "assistant_chat.latency_ms",
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
        );
        span.record("assistant_chat.input_tokens", totals.input);
        span.record("assistant_chat.output_tokens", totals.output);
        span.record("assistant_chat.cache_write_tokens", totals.cache_write);
        span.record("assistant_chat.cache_read_tokens", totals.cache_read);
        span.record("assistant_chat.cost_micros", totals.micros);
        span.record(
            "assistant_chat.tool_names",
            tracing::field::debug(&totals.tools),
        );
        // Emit one record inside the turn span for log sinks that do not export spans.
        span.in_scope(|| tracing::info!("Assistant Chat turn finished"));
    }
}

fn billing_error() -> RouterError {
    RouterError::Transport("Assistant Chat billing is unavailable".into())
}

fn actual_cost(rate: gateway::rates::RateRow, usage: TokenUsage) -> Option<i64> {
    let usage = gateway::CompletionResult {
        messages: Vec::new(),
        tool_calls: Vec::new(),
        input_tokens: usage.input?,
        output_tokens: usage.output?,
        cache_write_5m_tokens: usage.cache_write_5m,
        cache_write_1h_tokens: usage.cache_write_1h,
        cache_read_tokens: usage.cache_read,
    };
    let micros = i64::try_from(rate.cost_micros(&usage)).ok()?;
    (micros > 0).then_some(micros)
}

#[async_trait::async_trait]
impl AgentRouter for MeteredRouter<'_> {
    async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
        self.measured_step(history, tools)
            .await
            .map(|(step, _)| step)
    }

    async fn measured_step(
        &self,
        history: &[Turn],
        tools: &[Value],
    ) -> Result<(Step, TokenUsage), RouterError> {
        if matches!(self.payer, Payer::Client(None)) {
            return Ok(self.payer.refusal());
        }
        let pricing = self
            .router
            .chat_pricing(history, tools, self.system)
            .ok_or(RouterError::NotConfigured)?;
        let rate = gateway::rates::resolve(pricing.model, pricing.location, Utc::now())
            .map_err(|_| billing_error())?;
        let span = tracing::Span::current();
        span.record("assistant_chat.model", rate.model);
        span.record("assistant_chat.location", rate.location);
        let ceiling =
            i64::try_from(rate.worst_case_micros(pricing.input_bytes, pricing.max_output_tokens))
                .ok()
                .filter(|ceiling| *ceiling > 0)
                .ok_or_else(billing_error)?;
        let Some(hold) = self.reserve(ceiling).await? else {
            return Ok(self.payer.refusal());
        };
        let (step, usage) = match self
            .router
            .measured_chat_step(history, tools, self.system)
            .await
        {
            Ok(reply) => reply,
            Err(RouterError::NotConfigured) => {
                self.complete(&hold, None).await?;
                return Err(RouterError::NotConfigured);
            }
            Err(_) => {
                self.complete(&hold, None).await?;
                return Ok((
                    Step::Done(super::COMPLETION_FAILED.to_owned()),
                    TokenUsage::default(),
                ));
            }
        };
        let Some(cost) = actual_cost(rate, usage) else {
            self.complete(&hold, None).await?;
            return Err(billing_error());
        };
        self.complete(&hold, Some(cost.min(ceiling))).await?;
        self.record(&step, usage, cost.min(ceiling));
        if cost > ceiling {
            return Err(billing_error());
        }
        Ok((step, usage))
    }
}

#[cfg(test)]
mod tests {
    use super::super::scripted::Scripted;
    use super::*;
    use crate::agent_router::ChatPricing;

    /// Loses the ledger table while the provider is answering, and reports
    /// usage only when told to.
    struct LosesTheLedger<'a> {
        pg: &'a PostgresDb,
        table: &'static str,
        measured: bool,
    }

    #[async_trait::async_trait]
    impl AgentRouter for LosesTheLedger<'_> {
        fn chat_pricing(
            &self,
            history: &[Turn],
            tools: &[Value],
            system: &str,
        ) -> Option<ChatPricing<'_>> {
            Scripted.chat_pricing(history, tools, system)
        }

        async fn next_step(&self, history: &[Turn], tools: &[Value]) -> Result<Step, RouterError> {
            store::test_support::hide_table(self.pg, self.table).await;
            Scripted.next_step(history, tools).await
        }

        async fn measured_step(
            &self,
            history: &[Turn],
            tools: &[Value],
        ) -> Result<(Step, TokenUsage), RouterError> {
            let step = self.next_step(history, tools).await?;
            if self.measured {
                return Scripted.measured_step(history, tools).await;
            }
            Ok((step, TokenUsage::default()))
        }
    }

    /// Names a model with no published rate.
    struct Unpriced;

    #[async_trait::async_trait]
    impl AgentRouter for Unpriced {
        fn chat_pricing(&self, _: &[Turn], _: &[Value], _: &str) -> Option<ChatPricing<'_>> {
            Some(ChatPricing {
                model: "synthetic-model",
                location: "global",
                input_bytes: 1,
                max_output_tokens: 1,
            })
        }

        async fn next_step(&self, _: &[Turn], _: &[Value]) -> Result<Step, RouterError> {
            Ok(Step::Done("unpriced".into()))
        }
    }

    /// No answer is given that Navigator could not pay for: an empty balance
    /// is refused in words, and an unreadable ledger is an error.
    #[tokio::test]
    async fn an_unfunded_or_unreadable_ledger_answers_nothing() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, person) =
                store::test_support::seed_firm_with_new_brand(&db, "chat-billing").await;
            let project = store::test_support::seed_project_on_firm(&db, Some(firm), "Credit")
                .await
                .id;
            store::test_support::seed_project_notation(&db, project, person, Some("onboarding"))
                .await;
            let ask = [Turn::User("What is a Matter?".into())];
            let client = Payer::Client(Some(project));
            let metered = |payer| MeteredRouter::new(&Scripted, &db, &pg, payer, firm, "");

            let broke = metered(client).next_step(&ask, &[]).await.unwrap();
            assert!(matches!(broke, Step::Done(message) if message == OUT_OF_CREDIT));
            let unopened = metered(Payer::Client(None)).next_step(&ask, &[]).await;
            assert!(matches!(unopened, Ok(Step::Done(message)) if message == OUT_OF_CREDIT));
            let no_ledger = metered(Payer::Client(None)).reserve(1).await.unwrap();
            assert!(no_ledger.is_none());
            let answered = metered(Payer::Firm(person)).next_step(&ask, &[]).await;
            assert!(matches!(answered, Ok(Step::Call(_))));

            for (table, payer) in [
                ("workspace_credit_movement", client),
                ("daily_chat_allowance", Payer::Firm(person)),
            ] {
                store::test_support::hide_table(&pg, table).await;
                let refused = metered(payer).next_step(&ask, &[]).await;
                store::test_support::restore_table(&pg, table).await;
                assert!(matches!(refused, Err(RouterError::Transport(_))));
            }
            let funded = workspace_credit::top_up(&db, &pg, firm, project, 10_000_000, "funds");
            assert!(funded.await.unwrap());
            for (table, payer, measured) in [
                ("daily_chat_allowance", Payer::Firm(person), false),
                ("workspace_credit_movement", client, false),
                ("workspace_credit_movement", client, true),
            ] {
                let lost = LosesTheLedger {
                    pg: &pg,
                    table,
                    measured,
                };
                let unsettled = MeteredRouter::new(&lost, &db, &pg, payer, firm, "")
                    .next_step(&ask, &[])
                    .await;
                store::test_support::restore_table(&pg, table).await;
                assert!(unsettled.is_err());
            }
            // The unpriced model would answer, so only the missing rate withholds it.
            assert!(matches!(
                Unpriced.next_step(&ask, &[]).await,
                Ok(Step::Done(_))
            ));
            let unpriced = MeteredRouter::new(&Unpriced, &db, &pg, client, firm, "")
                .next_step(&ask, &[])
                .await;
            assert!(matches!(unpriced, Err(RouterError::Transport(_))));

            // A tool name the model invented is never recorded as it was written.
            let meter = metered(client);
            let invented =
                crate::agent_router::RoutedCall::named("invented", serde_json::json!({}));
            meter.record(&Step::Call(invented), TokenUsage::default(), 0);
            meter.record(&Step::Done("Answered.".into()), TokenUsage::default(), 0);
            let totals = meter.totals.lock().unwrap();
            assert_eq!(totals.tools.iter().collect::<Vec<_>>(), ["unknown"]);
        })
        .await;
    }
}
