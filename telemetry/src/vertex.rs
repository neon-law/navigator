//! Content-free metrics for Vertex client operations.

use std::time::Duration;

use opentelemetry::KeyValue;

const METER: &str = "navigator.vertex";
const TOKEN_USAGE: &str = "gen_ai.client.token.usage";
const OPERATION_DURATION: &str = "gen_ai.client.operation.duration";

/// Attributes the collector preserves for Vertex client metrics.
pub const GEN_AI_ATTRIBUTE_KEYS: &[&str] = &[
    "gen_ai.operation.name",
    "gen_ai.provider.name",
    "gen_ai.request.model",
    "gen_ai.token.type",
    "error.type",
];

/// Bounded operation labels for the Vertex adapters.
#[derive(Clone, Copy)]
pub enum Operation {
    Chat,
    GenerateContent,
    Embeddings,
}

impl Operation {
    fn label(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::GenerateContent => "generate_content",
            Self::Embeddings => "embeddings",
        }
    }
}

/// Bounded failure labels. Provider error messages never become labels.
#[derive(Clone, Copy)]
pub enum Failure {
    Configuration,
    Authentication,
    Retryable,
    Transport,
    InvalidResponse,
    InvalidModelOutput,
}

impl Failure {
    fn label(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::Authentication => "authentication",
            Self::Retryable => "retryable",
            Self::Transport => "transport",
            Self::InvalidResponse => "invalid_response",
            Self::InvalidModelOutput => "invalid_model_output",
        }
    }
}

/// Totals actually reported by the provider. Missing counts stay absent.
pub struct TokenUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
}

fn model_label(model: &str) -> &'static str {
    // Model overrides can contain arbitrary strings. Export only explicitly
    // recognized public catalog names and keep every other value in one bucket.
    [
        "claude-sonnet-5-5",
        "gemini-3.5-flash",
        "gemini-3.5-flash-lite",
        "gemini-embedding-001",
    ]
    .into_iter()
    .find(|known| *known == model)
    .unwrap_or("other")
}

/// Record one completed Vertex operation, including duration on failure.
/// Without an OTLP meter provider, these instruments are no-ops.
pub fn record(
    operation: Operation,
    model: &str,
    duration: Duration,
    result: Result<TokenUsage, Failure>,
) {
    let meter = opentelemetry::global::meter(METER);
    let histogram = meter
        .f64_histogram(OPERATION_DURATION)
        .with_unit("s")
        .with_boundaries(vec![
            0.01, 0.02, 0.04, 0.08, 0.16, 0.32, 0.64, 1.28, 2.56, 5.12, 10.24, 20.48, 40.96, 81.92,
        ])
        .build();
    let labels = [
        KeyValue::new("gen_ai.operation.name", operation.label()),
        KeyValue::new("gen_ai.provider.name", "gcp.vertex_ai"),
        KeyValue::new("gen_ai.request.model", model_label(model)),
    ];
    let with_label = |extra| {
        let [operation, provider, model] = labels.clone();
        [operation, provider, model, extra]
    };
    let duration = duration.as_secs_f64();
    match result {
        Ok(usage) => {
            histogram.record(duration, &labels);
            if usage.input.is_some() || usage.output.is_some() {
                let tokens = meter
                    .u64_histogram(TOKEN_USAGE)
                    .with_unit("{token}")
                    .with_boundaries(vec![
                        1.,
                        4.,
                        16.,
                        64.,
                        256.,
                        1024.,
                        4096.,
                        16_384.,
                        65_536.,
                        262_144.,
                        1_048_576.,
                        4_194_304.,
                        16_777_216.,
                        67_108_864.,
                    ])
                    .build();
                for (kind, count) in [("input", usage.input), ("output", usage.output)] {
                    if let Some(count) = count {
                        tokens.record(count, &with_label(KeyValue::new("gen_ai.token.type", kind)));
                    }
                }
            }
        }
        Err(error) => histogram.record(
            duration,
            &with_label(KeyValue::new("error.type", error.label())),
        ),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_model_override_cannot_become_a_metric_label() {
        assert_eq!(
            super::model_label("gemini-3.5-flash-lite"),
            "gemini-3.5-flash-lite"
        );
        assert_eq!(
            super::model_label("gemini-3.5-flash-lite-safe-test-suffix"),
            "other"
        );
        assert_eq!(super::model_label("Synthetic model"), "other");
    }

    #[test]
    fn each_failure_has_its_own_label() {
        use super::Failure;
        let labels: std::collections::BTreeSet<_> = [
            Failure::Configuration,
            Failure::Authentication,
            Failure::Retryable,
            Failure::Transport,
            Failure::InvalidResponse,
            Failure::InvalidModelOutput,
        ]
        .into_iter()
        .map(Failure::label)
        .collect();
        assert_eq!(labels.len(), 6);
    }
}
