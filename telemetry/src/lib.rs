#![allow(clippy::doc_markdown)]
//! The one observability seam for every Neon Law Navigator binary.
//!
//! [`init`] wires `tracing` once and returns a [`TelemetryGuard`] whose drop
//! flushes any pending OpenTelemetry export. Every `main` calls it with its
//! service name; nothing else hand-rolls a subscriber.
//!
//! Three export decisions, chosen by `OTEL_EXPORTER_OTLP_ENDPOINT` and the
//! OpenObserve variables:
//!
//! - **Unset (dev / CI / OSS fork)** — a human-readable `fmt` layer to stdout
//!   and nothing else. Zero OTel cost, no network.
//! - **Set with no OpenObserve variables** — stdout switches to structured JSON
//!   and the process exports all three signals over plain OTLP/gRPC to a
//!   collector. The collector owns backend credentials and fan-out.
//! - **Set with the complete OpenObserve contract** — stdout switches to
//!   **structured JSON** and the process exports **traces, metrics, and logs**
//!   directly over OTLP/gRPC to OpenObserve. `OTEL_EXPORTER_OTLP_ENDPOINT`
//!   selects the endpoint; `NAVIGATOR_OPENOBSERVE_USERNAME`,
//!   `NAVIGATOR_OPENOBSERVE_PASSWORD`, `NAVIGATOR_OPENOBSERVE_ORGANIZATION`,
//!   and `NAVIGATOR_OPENOBSERVE_STREAM` authenticate and route every signal.
//!   A partial OpenObserve contract falls back safely to stdout instead of
//!   attempting an unauthenticated export. The stdout JSON layer stays on in
//!   both exporting modes, so an export outage never means a lost local log
//!   line.
//!
//! **The one rule for anyone adding a span, metric, or log field (legal- and
//! engineering-council standing order): identifiers and counts, never
//! content.** A `notation_id`, a `service` name, an `outcome`, a duration, a
//! status code — yes. A client name, an answer body, an email address, a
//! document body — never. The [`SanitizingSubscriber`] is the source-side
//! backstop: it rejects unsafe log records before stdout or direct OpenObserve
//! OTLP export. Telemetry leaves the firm's trust boundary; client content does
//! not.

use base64::Engine as _;
use opentelemetry::metrics::Meter;
use opentelemetry::propagation::{Extractor, Injector};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry::KeyValue;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{WithExportConfig, WithTonicConfig};
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use opentelemetry_sdk::Resource;
use tracing::subscriber::Interest;
use tracing::{span, Event, Id, Metadata, Subscriber};
use tracing_core::span::Current;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::Layer;

pub mod forgejo_queue;
pub mod vertex;

/// The instrumentation scope name for durable-execution metrics.
const TRIGGER_METER: &str = "navigator.workflow.trigger";

/// Counter: how many times a workflow trigger POSTed to the DBOS ingress,
/// dimensioned by `service` and `outcome`. A flat line for a `service` that
/// should fire on a schedule is the signal that a trigger has silently stopped
/// — the exact failure that hid for days before this existed.
pub const TRIGGER_FIRED: &str = "navigator.workflow.trigger.fired";

/// Outcome label values for [`TRIGGER_FIRED`]. Status only — never content.
pub mod outcome {
    /// The ingress accepted the invocation (2xx).
    pub const ACCEPTED: &str = "accepted";
    /// The ingress answered but rejected it (e.g. 401 stale token, 404 service
    /// not registered).
    pub const REJECTED: &str = "rejected";
    /// The POST never got an answer (DNS, connect, or the 30s timeout).
    pub const TRANSPORT_ERROR: &str = "transport_error";
}

/// Flush-on-drop guard for the OTLP providers. Hold it for the lifetime of
/// `main`; dropping it (or calling [`TelemetryGuard::shutdown`]) exports any
/// batched spans/metrics/logs before the process exits.
#[must_use = "dropping the guard immediately flushes and tears down telemetry"]
pub struct TelemetryGuard {
    tracer: Option<SdkTracerProvider>,
    meter: Option<SdkMeterProvider>,
    logger: Option<SdkLoggerProvider>,
}

impl TelemetryGuard {
    /// Explicitly flush and tear down. Equivalent to dropping the guard; offered
    /// so a `main` can shut telemetry down ahead of other cleanup and read as
    /// intentional.
    pub fn shutdown(self) {}
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        if let Some(p) = self.tracer.take() {
            let _ = p.shutdown();
        }
        if let Some(m) = self.meter.take() {
            let _ = m.shutdown();
        }
        if let Some(l) = self.logger.take() {
            let _ = l.shutdown();
        }
    }
}

/// The three OTLP providers built for the export (prod) path, sharing one
/// [`Resource`]. Kept as a struct so [`init`] and the unit tests construct them
/// the same way — the tests exercise this without touching the process-global
/// subscriber, which can only be installed once.
struct ExportProviders {
    #[cfg(test)]
    resource: Resource,
    tracer: SdkTracerProvider,
    meter: SdkMeterProvider,
    logger: SdkLoggerProvider,
}

/// The source-side content boundary for every log sink.
///
/// Direct OpenObserve receives the same events that the process writes to
/// stdout, so a backend-side allow-list cannot protect either copy. This
/// subscriber rejects an event before delegating it to the configured layers
/// when one of its values is clearly content-bearing. Rejection is deliberate:
/// retaining a partial event would make an opaque id look like evidence about a
/// value that was not retained, and `tracing` does not provide a way to mutate
/// an event in place for all downstream layers.
struct SanitizingSubscriber<S> {
    inner: S,
}

impl<S> SanitizingSubscriber<S> {
    fn new(inner: S) -> Self {
        Self { inner }
    }
}

#[derive(Default)]
struct SafetyVisitor {
    unsafe_value: bool,
}

impl SafetyVisitor {
    fn inspect(&mut self, field: &tracing::field::Field, value: &str) {
        let name = field.name();
        let body_like = matches!(
            name,
            "answer"
                | "body"
                | "content"
                | "document"
                | "file_name"
                | "filename"
                | "payload"
                | "path"
                | "query"
                | "raw"
                | "response"
                | "sql"
                | "text"
                | "url"
                | "value"
        );
        let identity_like = matches!(
            name,
            "email"
                | "email_address"
                | "ein"
                | "government_id"
                | "phone"
                | "phone_number"
                | "ssn"
                | "tax_id"
        );

        let unsafe_source_path = name == "source_path"
            && value
                .chars()
                .any(|character| matches!(character, '?' | '@' | '='));
        self.unsafe_value = self.unsafe_value
            || identity_like
            || (body_like && !value.is_empty())
            || unsafe_source_path
            || contains_sensitive_text(value)
            || (name == "message" && looks_like_document_body(value));
    }
}

impl tracing::field::Visit for SafetyVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.inspect(field, &format!("{value:?}"));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.inspect(field, value);
    }
}

/// Detect content classes that must not reach a direct telemetry sink.
///
/// This is intentionally conservative for string values. Typed counters and
/// bounded enum fields are not converted to text by the visitor, so approved
/// numeric/id fields remain available to the operator while untrusted strings
/// are rejected when they resemble client content.
fn contains_sensitive_text(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let has_email_shape = lower.split_whitespace().any(|word| {
        let candidate = word.trim_matches(|c: char| "()[]{}<>,;:\"'".contains(c));
        let Some((local, domain)) = candidate.split_once('@') else {
            return false;
        };
        !local.is_empty() && domain.contains('.') && !domain.starts_with('.')
    });
    if has_email_shape {
        return true;
    }

    let digits = value.chars().filter(char::is_ascii_digit).count();
    let phone_shape = (10..=15).contains(&digits)
        && value.chars().any(|c| c.is_ascii_digit())
        && (value.contains('+')
            || value.contains('-')
            || value.contains('(')
            || value.contains(')')
            || value.split_whitespace().count() > 1);
    let government_id_shape = value
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|candidate| !candidate.is_empty())
        .any(|candidate| {
            let groups: Vec<_> = candidate.split('-').collect();
            matches!(groups.as_slice(), [a, b, c] if a.len() == 3
                && b.len() == 2
                && c.len() == 4
                && groups.iter().all(|group| group.chars().all(|c| c.is_ascii_digit())))
                || matches!(groups.as_slice(), [a, b] if a.len() == 2
                    && b.len() == 7
                    && groups.iter().all(|group| group.chars().all(|c| c.is_ascii_digit())))
                || ((9..=10).contains(&digits) && candidate.chars().all(|c| c.is_ascii_digit()))
        });

    phone_shape || government_id_shape
}

fn looks_like_document_body(value: &str) -> bool {
    value.len() > 160
        || value.contains('\n')
        || [
            "confidential",
            "agreement",
            "attorney-client",
            "client",
            "contract",
            "document",
            "defendant",
            "exhibit",
            "plaintiff",
            "the party shall",
        ]
        .iter()
        .any(|marker| value.to_ascii_lowercase().contains(marker))
}

impl<S: Subscriber> Subscriber for SanitizingSubscriber<S> {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.inner.enabled(metadata)
    }

    fn new_span(&self, span: &span::Attributes<'_>) -> Id {
        self.inner.new_span(span)
    }

    fn record(&self, span: &Id, values: &span::Record<'_>) {
        self.inner.record(span, values);
    }

    fn record_follows_from(&self, span: &Id, follows: &Id) {
        self.inner.record_follows_from(span, follows);
    }

    fn event(&self, event: &Event<'_>) {
        let mut visitor = SafetyVisitor::default();
        event.record(&mut visitor);
        if !visitor.unsafe_value {
            self.inner.event(event);
        }
    }

    fn enter(&self, span: &Id) {
        self.inner.enter(span);
    }

    fn exit(&self, span: &Id) {
        self.inner.exit(span);
    }

    fn clone_span(&self, id: &Id) -> Id {
        self.inner.clone_span(id)
    }

    fn try_close(&self, id: Id) -> bool {
        self.inner.try_close(id)
    }

    fn current_span(&self) -> Current {
        self.inner.current_span()
    }

    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        self.inner.register_callsite(metadata)
    }

    fn max_level_hint(&self) -> Option<tracing::metadata::LevelFilter> {
        self.inner.max_level_hint()
    }
}

/// The complete direct-OTLP contract OpenObserve requires. Keeping the
/// credential fields here, instead of at each exporter call site, guarantees
/// traces, metrics, and logs authenticate and land in the same organization
/// and stream.
#[derive(Debug, Eq, PartialEq)]
struct OpenObserveExportConfig {
    endpoint: String,
    authorization: String,
    organization: String,
    stream: String,
}

/// The process-side OTLP contract. A plain collector deliberately carries no
/// metadata; direct OpenObserve is the only backend-specific branch here.
#[derive(Debug, Eq, PartialEq)]
enum OtlpExportConfig {
    Collector { endpoint: String },
    OpenObserve(OpenObserveExportConfig),
}

impl OtlpExportConfig {
    fn endpoint(&self) -> &str {
        match self {
            Self::Collector { endpoint } => endpoint,
            Self::OpenObserve(config) => &config.endpoint,
        }
    }

    fn metadata(&self) -> opentelemetry_otlp::tonic_types::metadata::MetadataMap {
        match self {
            Self::Collector { .. } => opentelemetry_otlp::tonic_types::metadata::MetadataMap::new(),
            Self::OpenObserve(config) => config.metadata(),
        }
    }
}

impl OpenObserveExportConfig {
    fn metadata(&self) -> opentelemetry_otlp::tonic_types::metadata::MetadataMap {
        let mut metadata = opentelemetry_otlp::tonic_types::metadata::MetadataMap::new();
        metadata.insert(
            "authorization",
            self.authorization
                .parse()
                .expect("Basic authorization is valid gRPC metadata"),
        );
        metadata.insert(
            "organization",
            self.organization
                .parse()
                .expect("OpenObserve organization is valid gRPC metadata"),
        );
        metadata.insert(
            "stream-name",
            self.stream
                .parse()
                .expect("OpenObserve stream is valid gRPC metadata"),
        );
        metadata
    }
}

/// Normalize the raw `OTEL_EXPORTER_OTLP_ENDPOINT` value: an unset, empty, or
/// whitespace-only endpoint means "do not export" and yields `None`. Factored
/// out so the dev/prod branch decision is unit-testable without mutating
/// process env.
fn normalize_endpoint(raw: Option<String>) -> Option<String> {
    raw.filter(|v| !v.trim().is_empty())
}

fn required_config_value(name: &str, raw: Option<String>, missing: &mut Vec<String>) -> String {
    raw.filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            missing.push(name.to_string());
            String::new()
        })
}

/// Build the process-side OTLP contract. An unset endpoint preserves stdout-
/// only development. An endpoint with no OpenObserve values is a plain
/// collector contract. Once any OpenObserve value is set, all four credential
/// and routing values are mandatory: partial configuration must never cause an
/// unauthenticated export attempt.
fn otlp_export_config(
    endpoint: Option<String>,
    username: Option<String>,
    password: Option<String>,
    organization: Option<String>,
    stream: Option<String>,
) -> Result<Option<OtlpExportConfig>, String> {
    let Some(endpoint) = normalize_endpoint(endpoint) else {
        return Ok(None);
    };

    let configured = [&username, &password, &organization, &stream]
        .into_iter()
        .filter(|value| value.as_ref().is_some_and(|value| !value.trim().is_empty()))
        .count();
    if configured == 0 {
        return Ok(Some(OtlpExportConfig::Collector { endpoint }));
    }

    let mut missing = Vec::new();
    let username = required_config_value("NAVIGATOR_OPENOBSERVE_USERNAME", username, &mut missing);
    let password = required_config_value("NAVIGATOR_OPENOBSERVE_PASSWORD", password, &mut missing);
    let organization = required_config_value(
        "NAVIGATOR_OPENOBSERVE_ORGANIZATION",
        organization,
        &mut missing,
    );
    let stream = required_config_value("NAVIGATOR_OPENOBSERVE_STREAM", stream, &mut missing);
    if !missing.is_empty() {
        return Err(format!(
            "OTEL_EXPORTER_OTLP_ENDPOINT is set but OpenObserve export is disabled because {} {} missing",
            missing.join(", "),
            if missing.len() == 1 { "is" } else { "are" }
        ));
    }

    let authorization = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
    );
    Ok(Some(OtlpExportConfig::OpenObserve(
        OpenObserveExportConfig {
            endpoint,
            authorization,
            organization,
            stream,
        },
    )))
}

/// Build the trace / metric / log OTLP providers for `endpoint`, all sharing a
/// single [`Resource`] (DRY: one resource, three providers — never three
/// resources that can drift). Building an exporter does **not** open a
/// connection — tonic connects lazily on first export — so this is safe to call
/// offline (and the unit tests do exactly that).
fn build_export_providers(
    config: &OtlpExportConfig,
    service_name: &str,
    release: Option<&str>,
) -> ExportProviders {
    // Tag every signal with the deployed release (`YY.M.D`) under the OTel
    // `service.version` convention, so a span/metric/log in OpenObserve says
    // which release emitted it. This is the headless
    // counterpart to `web`'s `GET /version`: the worker and the trigger
    // CronJobs have no HTTP surface, but they self-report their release here.
    let mut builder = Resource::builder()
        .with_service_name(service_name.to_string())
        .with_attributes(resource_attributes_from_env());
    if let Some(release) = release {
        builder = builder.with_attribute(KeyValue::new("service.version", release.to_string()));
    }
    let resource = builder.build();

    // Traces — one batch span exporter.
    let span_exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_tonic()
        .with_endpoint(config.endpoint())
        .with_metadata(config.metadata())
        .build()
        .expect("build OTLP span exporter");
    let tracer = SdkTracerProvider::builder()
        .with_batch_exporter(span_exporter)
        .with_resource(resource.clone())
        .build();

    // Metrics — periodic OTLP push.
    let metric_exporter = opentelemetry_otlp::MetricExporter::builder()
        .with_tonic()
        .with_endpoint(config.endpoint())
        .with_metadata(config.metadata())
        .build()
        .expect("build OTLP metric exporter");
    let reader = opentelemetry_sdk::metrics::PeriodicReader::builder(metric_exporter).build();
    let meter = SdkMeterProvider::builder()
        .with_reader(reader)
        .with_resource(resource.clone())
        .build();

    // Logs — batch OTLP push, bridged from `tracing` (see [`init`]). The same
    // resource binds all three signals to one `service.name`.
    let log_exporter = opentelemetry_otlp::LogExporter::builder()
        .with_tonic()
        .with_endpoint(config.endpoint())
        .with_metadata(config.metadata())
        .build()
        .expect("build OTLP log exporter");
    let logger = SdkLoggerProvider::builder()
        .with_batch_exporter(log_exporter)
        .with_resource(resource.clone())
        .build();

    ExportProviders {
        #[cfg(test)]
        resource: resource.clone(),
        tracer,
        meter,
        logger,
    }
}

/// Merge `OTEL_RESOURCE_ATTRIBUTES` explicitly because `Resource::builder()`
/// does not run the SDK's environment detector. The deployment supplies pod
/// identity here; malformed or empty entries are ignored rather than turning
/// a telemetry identity hint into a boot failure.
fn resource_attributes_from_env() -> Vec<KeyValue> {
    std::env::var("OTEL_RESOURCE_ATTRIBUTES")
        .ok()
        .into_iter()
        .flat_map(|attributes| attributes.split(',').map(str::to_owned).collect::<Vec<_>>())
        .filter_map(|entry| {
            let (key, value) = entry.split_once('=')?;
            let key = key.trim();
            let value = value.trim();
            (!key.is_empty() && !value.is_empty())
                .then(|| KeyValue::new(key.to_string(), value.to_string()))
        })
        .collect()
}

/// Initialize the global `tracing` subscriber and, when configured, OTLP
/// export. Call exactly once per process, early in `main`.
pub fn init(default_service_name: &str) -> TelemetryGuard {
    let env_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    let export_config = otlp_export_config(
        std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok(),
        std::env::var("NAVIGATOR_OPENOBSERVE_USERNAME").ok(),
        std::env::var("NAVIGATOR_OPENOBSERVE_PASSWORD").ok(),
        std::env::var("NAVIGATOR_OPENOBSERVE_ORGANIZATION").ok(),
        std::env::var("NAVIGATOR_OPENOBSERVE_STREAM").ok(),
    );

    let service_name = std::env::var("OTEL_SERVICE_NAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_service_name.to_string());

    // The deployed release (`YY.M.D`), baked into every image as
    // `NAVIGATOR_RELEASE_TAG`. `None` on a local build (unset, or the honest
    // `unknown`), so dev telemetry carries no bogus version.
    let release = std::env::var("NAVIGATOR_RELEASE_TAG")
        .ok()
        .filter(|s| !s.trim().is_empty() && s != "unknown");

    let release_label = release.as_deref().unwrap_or("unknown").to_owned();

    // JSON to stdout when exporting so a deployment's log viewer parses each
    // field; human-readable otherwise. Boxed so both arms share one type.
    let fmt_layer = if export_config.as_ref().is_ok_and(Option::is_some) {
        tracing_subscriber::fmt::layer()
            .json()
            .event_format(ReleaseJson::new(release.clone()))
            .boxed()
    } else {
        tracing_subscriber::fmt::layer().boxed()
    };

    let config = match export_config {
        Ok(Some(config)) => config,
        stdout_only => {
            tracing::subscriber::set_global_default(SanitizingSubscriber::new(
                tracing_subscriber::registry()
                    .with(env_filter)
                    .with(fmt_layer),
            ))
            .expect("install telemetry subscriber");
            if let Err(error) = stdout_only {
                tracing::warn!(%error, "telemetry initialized (stdout only)");
            } else {
                tracing::info!(
                    service = %service_name,
                    release = %release_label,
                    "telemetry initialized (stdout only)"
                );
            }
            return TelemetryGuard {
                tracer: None,
                meter: None,
                logger: None,
            };
        }
    };

    let ExportProviders {
        tracer,
        meter,
        logger,
        ..
    } = build_export_providers(&config, &service_name, release.as_deref());

    opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());

    let otel_trace_layer =
        tracing_opentelemetry::layer().with_tracer(tracer.tracer(service_name.clone()));

    // Register the meter provider globally so `record_trigger_fired` (and any
    // future instrument) reaches it.
    opentelemetry::global::set_meter_provider(meter.clone());

    // Bridge `tracing` log records to the OTLP logger. This is the third layer
    // alongside the stdout fmt layer — logs **dual-emit** (stdout JSON *and*
    // OTLP), with the sanitizing subscriber in front of both direct sinks.
    let otel_log_layer = OpenTelemetryTracingBridge::new(&logger);

    tracing::subscriber::set_global_default(SanitizingSubscriber::new(
        tracing_subscriber::registry()
            .with(env_filter)
            .with(fmt_layer)
            .with(otel_trace_layer)
            .with(otel_log_layer),
    ))
    .expect("install telemetry subscriber");

    tracing::info!(
        service = %service_name,
        release = %release_label,
        "telemetry initialized (stdout + OTLP)"
    );

    TelemetryGuard {
        tracer: Some(tracer),
        meter: Some(meter),
        logger: Some(logger),
    }
}

/// The JSON stdout formatter, stamping the deployed release onto every line as
/// a top-level `release` key. OTLP already carries it as `service.version`;
/// this is the same fact for Cloud Logging, which reads stdout. A local build
/// has no release, so its lines pass through unchanged.
struct ReleaseJson {
    inner: tracing_subscriber::fmt::format::Format<tracing_subscriber::fmt::format::Json>,
    release: Option<String>,
}

impl ReleaseJson {
    fn new(release: Option<String>) -> Self {
        Self {
            inner: tracing_subscriber::fmt::format()
                .json()
                .with_current_span(true),
            release,
        }
    }
}

impl<S, N> tracing_subscriber::fmt::FormatEvent<S, N> for ReleaseJson
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    N: for<'a> tracing_subscriber::fmt::FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &tracing_subscriber::fmt::FmtContext<'_, S, N>,
        mut writer: tracing_subscriber::fmt::format::Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        let Some(release) = &self.release else {
            return self.inner.format_event(ctx, writer, event);
        };
        let mut line = String::new();
        let buffer = tracing_subscriber::fmt::format::Writer::new(&mut line);
        self.inner.format_event(ctx, buffer, event)?;
        writer.write_str(&with_release(line, release))
    }
}

/// `line` with a top-level `release` key; a line that is not a JSON object passes through unchanged.
fn with_release(line: String, release: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(line.trim_end()) {
        Ok(serde_json::Value::Object(mut fields)) => {
            fields.insert("release".into(), release.into());
            format!("{}\n", serde_json::Value::Object(fields))
        }
        _ => line,
    }
}

/// Record one workflow-trigger fire. Safe to call unconditionally: when OTLP is
/// not configured the global meter is a no-op, so this costs nothing in dev.
/// `service` is the workflow service name (e.g. `Archives`); `outcome` is one of
/// the [`outcome`] constants. Identifiers and counts only — never content.
pub fn record_trigger_fired(service: &str, outcome: &str) {
    let counter = opentelemetry::global::meter(TRIGGER_METER)
        .u64_counter(TRIGGER_FIRED)
        .build();
    counter.add(
        1,
        &[
            KeyValue::new("service", service.to_string()),
            KeyValue::new("outcome", outcome.to_string()),
        ],
    );
}

/// One bounded stage of authenticated email intake and durable delivery.
#[derive(Clone, Copy, Debug)]
pub enum EmailStage {
    Received,
    Archive,
    Trigger,
    SenderGate,
    Summary,
    Delivery,
}

impl EmailStage {
    fn label(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Archive => "archive",
            Self::Trigger => "trigger",
            Self::SenderGate => "sender_gate",
            Self::Summary => "summary",
            Self::Delivery => "delivery",
        }
    }
}

/// Bounded email outcomes; provider responses and error strings are never labels.
#[derive(Clone, Copy, Debug)]
pub enum EmailOutcome {
    Succeeded,
    Failed,
    Skipped,
    Confirmed,
    Unknown,
    Retry,
}

impl EmailOutcome {
    fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Confirmed => "confirmed",
            Self::Unknown => "unknown",
            Self::Retry => "retry",
        }
    }
}

/// Record one completed stage attempt. Receipt IDs correlate logs only; metric
/// labels contain bounded stage/outcome values. Call inside journaled closures.
pub fn record_email_stage(
    receipt_id: &str,
    stage: EmailStage,
    outcome: EmailOutcome,
    duration: std::time::Duration,
) {
    let stage = stage.label();
    let outcome = outcome.label();
    let duration_seconds = duration.as_secs_f64();
    tracing::info!(
        receipt_id,
        stage,
        outcome,
        duration_seconds,
        "email pipeline stage completed"
    );
    record_email_stage_with_meter(
        &opentelemetry::global::meter("navigator.email"),
        stage,
        outcome,
        duration_seconds,
    );
}

fn record_email_stage_with_meter(
    meter: &opentelemetry::metrics::Meter,
    stage: &'static str,
    outcome: &'static str,
    duration_seconds: f64,
) {
    let labels = [
        KeyValue::new("stage", stage),
        KeyValue::new("outcome", outcome),
    ];
    meter
        .u64_counter("navigator.email.stage.completed")
        .build()
        .add(1, &labels);
    meter
        .f64_histogram("navigator.email.stage.duration")
        .with_unit("s")
        .build()
        .record(duration_seconds, &labels);
}

/// Receipt-to-confirmed-delivery latency, recorded only on a fresh confirmation.
pub fn record_email_delivery_latency(seconds: f64) {
    opentelemetry::global::meter("navigator.email")
        .f64_histogram("navigator.email.delivery.latency")
        .with_unit("s")
        .build()
        .record(seconds.max(0.0), &[]);
}

/// The instrumentation scope name for the `/mcp` tool-call metric.
const MCP_METER: &str = "navigator.mcp";

/// Counter: how many times a tool was invoked over the `/mcp` JSON-RPC surface,
/// dimensioned by `tool` and `outcome`. The A2A surface already audits its tool
/// calls; this is the matching signal for the *direct* `/mcp` callers (Claude.ai
/// Connectors, Claude Code, LibreChat) so neither protocol surface that
/// shares the one tool catalog is blind in prod.
pub const MCP_TOOL_CALLED: &str = "navigator.mcp.tool.called";

/// Outcome label values for [`MCP_TOOL_CALLED`]. Status only — never the
/// arguments a client passed nor the tool's result body.
pub mod mcp_outcome {
    /// The tool ran and returned a result.
    pub const OK: &str = "ok";
    /// The tool returned a `ToolError` (rendered to the caller as an `isError`
    /// result per MCP convention).
    pub const ERROR: &str = "error";
}

/// Record one `/mcp` tool invocation. Safe to call unconditionally: when OTLP is
/// not configured the global meter is a no-op, so this costs nothing in dev.
/// `tool` is the namespaced tool name (e.g. `create_person`); `outcome` is
/// one of the [`mcp_outcome`] constants. Identifiers and counts only — the tool
/// name and the outcome enum, never the arguments or the result.
pub fn record_mcp_tool_called(tool: &str, outcome: &str) {
    let counter = opentelemetry::global::meter(MCP_METER)
        .u64_counter(MCP_TOOL_CALLED)
        .build();
    counter.add(
        1,
        &[
            KeyValue::new("tool", tool.to_string()),
            KeyValue::new("outcome", outcome.to_string()),
        ],
    );
}

/// The instrumentation scope name for public website visit metrics.
const WEB_VISIT_METER: &str = "navigator.web.visit";

/// Counter: how many public website page views reached `web`, dimensioned only
/// by bounded aggregate labels. No IP address, user-agent, raw query string,
/// full URL, referrer URL, session id, or person id is ever attached.
pub const WEB_VISIT_COUNT: &str = "navigator.web.visit.count";

/// Attribute keys emitted by [`record_web_visit`]. Keep this beside the
/// recorder so the collector pinning test reads the source contract rather
/// than carrying a second hand-maintained list.
pub const WEB_VISIT_ATTRIBUTE_KEYS: &[&str] =
    &["http.route", "country", "source", "locale", "status_class"];

/// Record one public website visit. Safe to call unconditionally: when OTLP is
/// not configured the global meter is a no-op, so this costs nothing in dev.
/// `http.route` is the matched route pattern, `country` is a trusted edge-supplied
/// region/country code or `ZZ`, `source` is a bounded UTM/ref/referrer source
/// bucket, `locale` is a bounded route-derived language bucket, and
/// `status_class` is a coarse HTTP status family.
pub fn record_web_visit(
    route: &str,
    country: &str,
    source: &str,
    locale: &str,
    status_class: &str,
) {
    let counter = opentelemetry::global::meter(WEB_VISIT_METER)
        .u64_counter(WEB_VISIT_COUNT)
        .build();
    counter.add(
        1,
        &[
            KeyValue::new("http.route", route.to_string()),
            KeyValue::new("country", country.to_string()),
            KeyValue::new("source", source.to_string()),
            KeyValue::new("locale", locale.to_string()),
            KeyValue::new("status_class", status_class.to_string()),
        ],
    );
}

/// The instrumentation scope for Neon Law funnel metrics.
const FUNNEL_METER: &str = "navigator.funnel";

/// Counter: one increment for each real Neon Law funnel step, dimensioned by
/// the bounded step name. The event helper below emits the matching
/// identifier-only structured event.
pub const FUNNEL_STEP: &str = "navigator.funnel.step";

/// Attribute keys emitted by [`record_funnel_event`].
pub const FUNNEL_EVENT_ATTRIBUTE_KEYS: &[&str] = &[
    "step",
    "lead_id",
    "brand",
    "source_path",
    "sms_consent",
    "person_id",
    "project_id",
    "notation_id",
    "service_id",
    "channel",
];

/// Attribute keys emitted by the `navigator.funnel.step` counter.
pub const FUNNEL_STEP_ATTRIBUTE_KEYS: &[&str] = &["step"];

/// Neon Law funnel step names. These values are both the structured event's
/// `step` field and the metric's `step` attribute.
pub mod funnel_step {
    /// An anonymous lead was persisted.
    pub const LEAD_CAPTURED: &str = "funnel.lead_captured";
    /// A client accepted an engagement offer from the start door.
    pub const OFFER_ACCEPTED: &str = "funnel.offer_accepted";
    /// A notation's questionnaire reached its terminal state.
    pub const INTAKE_COMPLETE: &str = "funnel.intake_complete";
    /// A notation entered the lawyer review gate.
    pub const REVIEW_ENTERED: &str = "funnel.review_entered";
    /// An approved notation moved into an outbound channel.
    pub const SENT: &str = "funnel.sent";
}

/// The outbound channel for [`FunnelEvent::Sent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunnelChannel {
    /// The reviewed draft was handed off by email.
    Email,
    /// The reviewed draft was handed off for e-signature.
    Signature,
}

impl FunnelChannel {
    /// The bounded value written to the event and metric dimensions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Signature => "signature",
        }
    }
}

/// One identifier-only event in the Neon Law funnel.
#[derive(Debug, Clone, Copy)]
pub enum FunnelEvent<'a> {
    /// A public lead was accepted and persisted.
    LeadCaptured {
        lead_id: &'a str,
        brand: &'a str,
        source_path: &'a str,
        sms_consent: bool,
    },
    /// A client accepted an engagement offer through the service start
    /// door: the offer's matter and notation exist and its terms are on
    /// record as proposed answers. Identifiers only — the terms themselves
    /// are client content, never telemetry.
    OfferAccepted {
        person_id: &'a str,
        project_id: &'a str,
        notation_id: &'a str,
        service_id: &'a str,
        brand: &'a str,
    },
    /// A questionnaire reached its terminal state.
    IntakeComplete {
        notation_id: &'a str,
        project_id: &'a str,
    },
    /// A notation entered lawyer review.
    ReviewEntered {
        notation_id: &'a str,
        project_id: &'a str,
    },
    /// An approved notation moved into an outbound channel.
    Sent {
        notation_id: &'a str,
        project_id: &'a str,
        channel: FunnelChannel,
    },
}

impl FunnelEvent<'_> {
    fn step(&self) -> &'static str {
        match self {
            Self::LeadCaptured { .. } => funnel_step::LEAD_CAPTURED,
            Self::OfferAccepted { .. } => funnel_step::OFFER_ACCEPTED,
            Self::IntakeComplete { .. } => funnel_step::INTAKE_COMPLETE,
            Self::ReviewEntered { .. } => funnel_step::REVIEW_ENTERED,
            Self::Sent { .. } => funnel_step::SENT,
        }
    }
}

/// Emit one structured Neon Law funnel event and increment its counter.
///
/// The enum is deliberately closed so a call site can provide only the
/// identifiers and bounded values belonging to that step. No address, email,
/// phone, name, matter title, or Project code can enter this event family.
pub fn record_funnel_event(event: FunnelEvent<'_>) {
    let step = event.step();
    record_funnel_step(step);
    match event {
        FunnelEvent::LeadCaptured {
            lead_id,
            brand,
            source_path,
            sms_consent,
        } => tracing::info!(
            target: "funnel",
            step,
            lead_id,
            brand,
            source_path,
            sms_consent,
        ),
        FunnelEvent::OfferAccepted {
            person_id,
            project_id,
            notation_id,
            service_id,
            brand,
        } => tracing::info!(
            target: "funnel",
            step,
            person_id,
            project_id,
            notation_id,
            service_id,
            brand,
        ),
        FunnelEvent::IntakeComplete {
            notation_id,
            project_id,
        } => tracing::info!(target: "funnel", step, notation_id, project_id),
        FunnelEvent::ReviewEntered {
            notation_id,
            project_id,
        } => tracing::info!(target: "funnel", step, notation_id, project_id),
        FunnelEvent::Sent {
            notation_id,
            project_id,
            channel,
        } => {
            let channel = channel.as_str();
            tracing::info!(target: "funnel", step, notation_id, project_id, channel);
        }
    }
}

/// Increment the Neon Law funnel counter. Safe to call unconditionally: an
/// unconfigured OpenTelemetry global provider is a no-op.
pub fn record_funnel_step(step: &str) {
    let meter = opentelemetry::global::meter(FUNNEL_METER);
    record_funnel_step_with_meter(&meter, step);
}

fn record_funnel_step_with_meter(meter: &Meter, step: &str) {
    let counter = meter.u64_counter(FUNNEL_STEP).build();
    counter.add(1, &[KeyValue::new("step", step.to_string())]);
}

/// The instrumentation scope for the Nightly Project Update.
const NIGHTLY_PROJECT_UPDATE_METER: &str = "navigator.nightly_project_update";

/// Counter: one increment per finished Nightly Project Update, dimensioned by
/// `outcome` ([`nightly_outcome`]). No increment in a day is the missed-run
/// signal; a `degraded` increment is the failed-children signal.
pub const NIGHTLY_PROJECT_UPDATE_RUN: &str = "navigator.nightly_project_update.run";

/// Counter: failed (Project, tag) children of one run, dimensioned by the tag
/// as `stage` and a bounded cause code as `error.type`. Never a Project id.
pub const NIGHTLY_PROJECT_UPDATE_CHILD_FAILED: &str =
    "navigator.nightly_project_update.child_failed";

/// Attribute keys emitted by the Nightly Project Update counters.
pub const NIGHTLY_PROJECT_UPDATE_ATTRIBUTE_KEYS: &[&str] = &["outcome", "stage", "error.type"];

/// Outcome values for [`NIGHTLY_PROJECT_UPDATE_RUN`].
pub mod nightly_outcome {
    /// Every child succeeded.
    pub const CLEAN: &str = "clean";
    /// At least one child failed.
    pub const DEGRADED: &str = "degraded";
}

/// Start both run series at zero so the first run after a worker restart is
/// an increase a PromQL `increase()` can see. Call once at worker startup.
pub fn register_nightly_project_update() {
    let meter = opentelemetry::global::meter(NIGHTLY_PROJECT_UPDATE_METER);
    let counter = meter.u64_counter(NIGHTLY_PROJECT_UPDATE_RUN).build();
    for outcome in [nightly_outcome::CLEAN, nightly_outcome::DEGRADED] {
        counter.add(0, &[KeyValue::new("outcome", outcome)]);
    }
}

/// Record one finished run and its failed children, each as
/// `(stage, error_type, count)`. The outcome follows from the failures.
pub fn record_nightly_project_update(failures: &[(&str, &str, u64)]) {
    let meter = opentelemetry::global::meter(NIGHTLY_PROJECT_UPDATE_METER);
    record_nightly_project_update_with_meter(&meter, failures);
}

fn record_nightly_project_update_with_meter(meter: &Meter, failures: &[(&str, &str, u64)]) {
    let children = meter
        .u64_counter(NIGHTLY_PROJECT_UPDATE_CHILD_FAILED)
        .build();
    for (stage, error_type, count) in failures {
        children.add(
            *count,
            &[
                KeyValue::new("stage", (*stage).to_string()),
                KeyValue::new("error.type", (*error_type).to_string()),
            ],
        );
    }
    let outcome = if failures.iter().any(|(_, _, count)| *count > 0) {
        nightly_outcome::DEGRADED
    } else {
        nightly_outcome::CLEAN
    };
    meter
        .u64_counter(NIGHTLY_PROJECT_UPDATE_RUN)
        .build()
        .add(1, &[KeyValue::new("outcome", outcome)]);
}

/// The instrumentation scope for the Archives workflow (ENG-1291).
const ARCHIVES_METER: &str = "navigator.archives";

/// Counter: one increment per finished Archives run, by `outcome`
/// ([`archives_outcome`]). A `failed` increment is the failed-run signal.
pub const ARCHIVES_RUN: &str = "navigator.archives.run";

/// Counter: tables an Archives run wrote. Runs fire twice a day, so no
/// increase over 13 hours is the stale-archive signal, whether the run never
/// started or ran and wrote nothing. Counts only — never a table name.
pub const ARCHIVES_TABLE_WRITTEN: &str = "navigator.archives.table_written";

/// Attribute keys emitted by the Archives counters.
pub const ARCHIVES_ATTRIBUTE_KEYS: &[&str] = &["outcome"];

/// Attribute keys on each `inbox triage step` log (LAW-748): one log per
/// step of the inbox decision tree, inside the per-message `inbox triage`
/// span so the trace id ties a message's steps together. Identifiers and
/// bounded enums only: no sender address, subject, case number, or party
/// name. `cli/tests/audit_fields_exported.rs` holds the emitting call site,
/// this list, and the collector's allow-list to one another.
pub const INBOX_TRIAGE_STEP_ATTRIBUTE_KEYS: &[&str] = &[
    "message_id",
    "step",
    "triage_method",
    "outcome",
    "reason",
    "project_id",
    "jurisdiction",
    "court",
    "court_state",
    "sender_rule",
    "jev_options",
];

/// Outcome values for [`ARCHIVES_RUN`].
pub mod archives_outcome {
    /// Every table with rows was written.
    pub const CLEAN: &str = "clean";
    /// A table failed to write, or PostgreSQL coverage did not publish.
    pub const FAILED: &str = "failed";
}

/// Start every Archives series at zero so a missed run after a host restart
/// is a gap `increase()` can see. Call once wherever Archives is bound.
pub fn register_archives() {
    let meter = opentelemetry::global::meter(ARCHIVES_METER);
    let runs = meter.u64_counter(ARCHIVES_RUN).build();
    for outcome in [archives_outcome::CLEAN, archives_outcome::FAILED] {
        runs.add(0, &[KeyValue::new("outcome", outcome)]);
    }
    meter
        .u64_counter(ARCHIVES_TABLE_WRITTEN)
        .build()
        .add(0, &[]);
}

/// Record one finished Archives run: how many tables it wrote and whether
/// it ended as a failure.
pub fn record_archives_run(tables_written: u64, failed: bool) {
    let meter = opentelemetry::global::meter(ARCHIVES_METER);
    record_archives_run_with_meter(&meter, tables_written, failed);
}

fn record_archives_run_with_meter(meter: &Meter, tables_written: u64, failed: bool) {
    meter
        .u64_counter(ARCHIVES_TABLE_WRITTEN)
        .build()
        .add(tables_written, &[]);
    let outcome = if failed {
        archives_outcome::FAILED
    } else {
        archives_outcome::CLEAN
    };
    meter
        .u64_counter(ARCHIVES_RUN)
        .build()
        .add(1, &[KeyValue::new("outcome", outcome)]);
}

/// The instrumentation scope for the Forgejo runner controller (ENG-1238).
const FORGEJO_METER: &str = "navigator.forgejo";

/// Counter: one per controller tick, by `outcome` (`ok` | `error`). A flat
/// line is the controller-stopped signal.
pub const FORGEJO_CONTROLLER_TICK: &str = "navigator.forgejo.controller.tick";
/// Gauge: seconds the oldest waiting run of a repository has waited; 0 when
/// none waits. By `forgejo.repository`.
pub const FORGEJO_RUN_OLDEST_WAITING: &str = "navigator.forgejo.run.oldest_waiting_seconds";
/// Counter: finished runs, by `forgejo.repository`, `forgejo.workflow`,
/// `forgejo.event` and `outcome` (Forgejo's run status).
pub const FORGEJO_RUN_FINISHED: &str = "navigator.forgejo.run.finished";
/// Histogram: seconds from a run's creation to its start — the queue time a
/// missing runner shows up in. Exported to Prometheus as
/// `forgejo_job_queue_seconds`-shaped buckets.
pub const FORGEJO_RUN_QUEUE_SECONDS: &str = "navigator.forgejo.run.queue_seconds";
/// Histogram: seconds from a run's start to its end.
pub const FORGEJO_RUN_DURATION_SECONDS: &str = "navigator.forgejo.run.duration_seconds";
/// Counter: runner Jobs and registrations recovery removed.
pub const FORGEJO_RUNNER_ORPHAN_CLEANED: &str = "navigator.forgejo.runner.orphan_cleaned";
/// Gauge: 1 while a repository's `main` head has had no CD run for 15
/// minutes, else 0. By `forgejo.repository`.
pub const FORGEJO_CD_MISSED: &str = "navigator.forgejo.cd.missed";

/// Attribute keys the Forgejo metrics carry. The repository is
/// `<firm>/<project code>`; nothing else names a matter.
pub const FORGEJO_ATTRIBUTE_KEYS: &[&str] = &[
    "outcome",
    "forgejo.repository",
    "forgejo.workflow",
    "forgejo.event",
];

/// One finished Forgejo Actions run.
pub struct ForgejoRunFinished<'a> {
    pub repository: &'a str,
    pub workflow: &'a str,
    pub event: &'a str,
    pub outcome: &'a str,
    pub queue_seconds: Option<f64>,
    pub duration_seconds: Option<f64>,
}

/// Start the tick and orphan series at zero so a restart is visible to
/// `increase()`. Call once when the controller starts.
pub fn register_forgejo_controller() {
    let meter = opentelemetry::global::meter(FORGEJO_METER);
    let ticks = meter.u64_counter(FORGEJO_CONTROLLER_TICK).build();
    for outcome in ["ok", "error"] {
        ticks.add(0, &[KeyValue::new("outcome", outcome)]);
    }
    meter
        .u64_counter(FORGEJO_RUNNER_ORPHAN_CLEANED)
        .build()
        .add(0, &[]);
}

/// Record one controller tick.
pub fn record_forgejo_tick(outcome: &str, orphans_cleaned: u64) {
    let meter = opentelemetry::global::meter(FORGEJO_METER);
    meter
        .u64_counter(FORGEJO_CONTROLLER_TICK)
        .build()
        .add(1, &[KeyValue::new("outcome", outcome.to_owned())]);
    meter
        .u64_counter(FORGEJO_RUNNER_ORPHAN_CLEANED)
        .build()
        .add(orphans_cleaned, &[]);
}

/// Record a repository's oldest waiting run and whether its `main` head has
/// gone without a CD run.
pub fn record_forgejo_repository(repository: &str, oldest_waiting_seconds: f64, cd_missed: bool) {
    let meter = opentelemetry::global::meter(FORGEJO_METER);
    let attributes = [KeyValue::new("forgejo.repository", repository.to_owned())];
    meter
        .f64_gauge(FORGEJO_RUN_OLDEST_WAITING)
        .build()
        .record(oldest_waiting_seconds, &attributes);
    meter
        .u64_gauge(FORGEJO_CD_MISSED)
        .build()
        .record(u64::from(cd_missed), &attributes);
}

/// Record one finished run.
pub fn record_forgejo_run_finished(run: &ForgejoRunFinished<'_>) {
    let meter = opentelemetry::global::meter(FORGEJO_METER);
    record_forgejo_run_finished_with_meter(&meter, run);
}

fn record_forgejo_run_finished_with_meter(meter: &Meter, run: &ForgejoRunFinished<'_>) {
    let attributes = [
        KeyValue::new("forgejo.repository", run.repository.to_owned()),
        KeyValue::new("forgejo.workflow", run.workflow.to_owned()),
        KeyValue::new("forgejo.event", run.event.to_owned()),
        KeyValue::new("outcome", run.outcome.to_owned()),
    ];
    meter
        .u64_counter(FORGEJO_RUN_FINISHED)
        .build()
        .add(1, &attributes);
    if let Some(seconds) = run.queue_seconds {
        meter
            .f64_histogram(FORGEJO_RUN_QUEUE_SECONDS)
            .build()
            .record(seconds, &attributes[..3]);
    }
    if let Some(seconds) = run.duration_seconds {
        meter
            .f64_histogram(FORGEJO_RUN_DURATION_SECONDS)
            .build()
            .record(seconds, &attributes);
    }
}

/// The instrumentation scope for browser sign-in metrics.
const AUTH_METER: &str = "navigator.auth";

/// Counter for completed browser sign-in callbacks, dimensioned by provider
/// and bounded outcome.
pub const AUTH_SIGN_IN: &str = "navigator.auth.sign_in";

/// Attribute keys emitted by [`record_auth_event`].
pub const AUTH_EVENT_ATTRIBUTE_KEYS: &[&str] = &[
    "event",
    "person_id",
    "provider",
    "brand",
    "first_link",
    "reason",
    "error_class",
];

/// Attribute keys emitted by the `navigator.auth.sign_in` counter.
pub const AUTH_SIGN_IN_ATTRIBUTE_KEYS: &[&str] = &["provider", "outcome"];

/// Bounded outcome values for [`AUTH_SIGN_IN`].
pub mod auth_outcome {
    /// A provider callback created a session.
    pub const SIGNED_IN: &str = "signed_in";
    /// A provider callback was refused.
    pub const REFUSED: &str = "refused";
    /// A provider callback could not resolve a Person because the store failed.
    pub const FAILED: &str = "failed";
}

/// The provider values allowed in sign-in telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthProvider {
    /// Google sign-in through the primary OIDC slot.
    Google,
    /// Microsoft Entra sign-in.
    Microsoft,
    /// Sign in with Apple.
    Apple,
}

impl AuthProvider {
    /// The bounded value written to the event and metric dimensions.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Microsoft => "microsoft",
            Self::Apple => "apple",
        }
    }
}

/// The refusal reasons allowed in sign-in telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthSignInReason {
    /// No subject matched and the token carried no usable email claim.
    NoSubjectMatchNoEmail,
    /// No admitted person matched the token's email claim.
    EmailUnmatched,
    /// A matching person is not admitted for sign-in.
    NotAdmitted,
    /// The provider token failed verification.
    TokenInvalid,
    /// The token verified, but its signing tenant is not on the deployment's
    /// Microsoft tenant allowlist.
    TenantNotAllowed,
    /// A sign-in from a foreign Microsoft tenant asserted an address that
    /// already belongs to a Person; it is refused, never linked.
    AddressInUse,
}

impl AuthSignInReason {
    /// The bounded value written to the refusal event and log.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoSubjectMatchNoEmail => "no_subject_match_no_email",
            Self::EmailUnmatched => "email_unmatched",
            Self::NotAdmitted => "not_admitted",
            Self::TokenInvalid => "token_invalid",
            Self::TenantNotAllowed => "tenant_not_allowed",
            Self::AddressInUse => "address_in_use",
        }
    }
}

/// The bounded classes of failures resolving a Person during sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthSignInFailure {
    /// A read or write against the Person store failed.
    Store,
}

impl AuthSignInFailure {
    /// The bounded value written to the failed sign-in event and log.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Store => "store",
        }
    }
}

/// One identifier-only browser sign-in outcome.
#[derive(Debug, Clone, Copy)]
pub enum AuthEvent<'a> {
    /// A provider callback created an application session.
    SignedIn {
        /// The local Person identifier.
        person_id: &'a str,
        /// The provider that issued the callback token.
        provider: AuthProvider,
        /// The resolved house brand.
        brand: &'a str,
        /// Whether this sign-in is known to have persisted a provider link.
        first_link: bool,
    },
    /// A provider callback was refused after token processing.
    SignInRefused {
        /// The provider that issued the callback token.
        provider: AuthProvider,
        /// The resolved house brand.
        brand: &'a str,
        /// The bounded refusal reason.
        reason: AuthSignInReason,
    },
    /// A provider callback could not resolve a Person because the store failed.
    SignInFailed {
        /// The provider that issued the callback token.
        provider: AuthProvider,
        /// The resolved house brand.
        brand: &'a str,
        /// The bounded store failure class.
        error_class: AuthSignInFailure,
    },
    /// A Person row written before sign-in identifiers were split per
    /// provider converged: the identifier it held in the generic slot moved
    /// into the presenting provider's own column.
    ///
    /// This is a migration signal, not a sign-in outcome — the sign-in that
    /// triggered it emits its own [`Self::SignedIn`]. Each legacy row can
    /// produce this at most once, so the event going quiet across every
    /// deployment is the evidence that the resolver's legacy branch has no
    /// rows left to heal and can be retired (ENG-783).
    LegacySubjectRelinked {
        /// The provider that adopted the identifier.
        provider: AuthProvider,
    },
}

/// Emit one structured browser sign-in event and increment its counter.
pub fn record_auth_event(event: AuthEvent<'_>) {
    match event {
        AuthEvent::SignedIn {
            person_id,
            provider,
            brand,
            first_link,
        } => {
            record_auth_sign_in(provider, auth_outcome::SIGNED_IN);
            let provider = provider.as_str();
            tracing::info!(
                target: "auth",
                event = "auth.signed_in",
                person_id,
                provider,
                brand,
                first_link,
            );
        }
        AuthEvent::SignInRefused {
            provider,
            brand,
            reason,
        } => {
            record_auth_sign_in(provider, auth_outcome::REFUSED);
            let (provider, reason) = (provider.as_str(), reason.as_str());
            tracing::info!(
                target: "auth",
                event = "auth.sign_in_refused",
                provider,
                brand,
                reason,
            );
        }
        AuthEvent::SignInFailed {
            provider,
            brand,
            error_class,
        } => {
            record_auth_sign_in(provider, auth_outcome::FAILED);
            let (provider, error_class) = (provider.as_str(), error_class.as_str());
            tracing::warn!(
                target: "auth",
                event = "auth.sign_in_failed",
                provider,
                brand,
                error_class,
            );
        }
        AuthEvent::LegacySubjectRelinked { provider } => {
            // No counter: `navigator.auth.sign_in` charts sign-in outcomes,
            // and a convergence is not one of them. The sign-in it rode in on
            // increments that counter on its own.
            let provider = provider.as_str();
            tracing::info!(
                target: "auth",
                event = "auth.legacy_subject_relinked",
                provider,
            );
        }
    }
}

/// Increment the browser sign-in counter. An unconfigured OpenTelemetry
/// global provider is a no-op.
pub fn record_auth_sign_in(provider: AuthProvider, outcome: &str) {
    let meter = opentelemetry::global::meter(AUTH_METER);
    record_auth_sign_in_with_meter(&meter, provider, outcome);
}

fn record_auth_sign_in_with_meter(meter: &Meter, provider: AuthProvider, outcome: &str) {
    let counter = meter.u64_counter(AUTH_SIGN_IN).build();
    counter.add(
        1,
        &[
            KeyValue::new("provider", provider.as_str().to_string()),
            KeyValue::new("outcome", outcome.to_string()),
        ],
    );
}

// ---------------------------------------------------------------------------
// Cross-service trace propagation (W3C `traceparent`).
//
// The one place the inject/extract pair lives, so every boundary crossing
// speaks the same wire format: `workflows::trigger` injects on the outbound
// POST to the DBOS ingress; the `Archives` / `Notation` handlers extract
// from `ctx.headers()` and parent their spans on the result, so a trace begun
// in `web` continues through the durable workflow. The helpers take a plain
// `opentelemetry::Context` and `&str` header values — never reqwest's
// `HeaderMap<HeaderValue>` nor a `HeaderMap<String>` — so both
// sides reuse them without type coupling.
//
// LEGAL (#2): only trace context crosses here — `traceparent` is
// `version-traceid-spanid-flags`, all opaque. Never put a client field in
// baggage or a propagated header.
// ---------------------------------------------------------------------------

/// Collects the propagator's injected headers into name/value pairs for a
/// caller to attach to its outbound request.
struct HeaderCollector(Vec<(String, String)>);

impl Injector for HeaderCollector {
    fn set(&mut self, key: &str, value: String) {
        self.0.push((key.to_string(), value));
    }
}

/// Extracts trace context from a fixed `traceparent` / `tracestate` pair — the
/// only two headers `TraceContextPropagator` reads.
struct PairExtractor<'a> {
    traceparent: Option<&'a str>,
    tracestate: Option<&'a str>,
}

impl Extractor for PairExtractor<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        match key {
            "traceparent" => self.traceparent,
            "tracestate" => self.tracestate,
            _ => None,
        }
    }

    fn keys(&self) -> Vec<&str> {
        ["traceparent", "tracestate"]
            .into_iter()
            .filter(|k| self.get(k).is_some())
            .collect()
    }
}

/// Inject the W3C trace context of `cx` into HTTP header name/value pairs (the
/// outbound side of cross-service tracing). Returns the propagation headers —
/// typically `traceparent`, plus `tracestate` when present — for the caller to
/// attach to its request. Empty when no sampled span is active or OTLP is
/// unconfigured (the global propagator is then a no-op), so tracing degrades
/// gracefully: the caller simply attaches nothing.
#[must_use]
pub fn trace_context_headers(cx: &opentelemetry::Context) -> Vec<(String, String)> {
    let mut collector = HeaderCollector(Vec::new());
    opentelemetry::global::get_text_map_propagator(|p| p.inject_context(cx, &mut collector));
    collector.0
}

/// Inject the *current* tracing span's trace context — the common call site
/// (the caller is inside an instrumented span). Convenience wrapper over
/// [`trace_context_headers`].
#[must_use]
pub fn current_trace_context_headers() -> Vec<(String, String)> {
    use tracing_opentelemetry::OpenTelemetrySpanExt;
    trace_context_headers(&tracing::Span::current().context())
}

/// Rebuild the parent [`opentelemetry::Context`] from the W3C trace headers a
/// handler received (the receiving side). Pass the incoming `traceparent` and
/// `tracestate` header values. Attach the result to a span with
/// `tracing_opentelemetry::OpenTelemetrySpanExt::set_parent` so the handler's
/// spans join the caller's trace. Returns an empty context (a fresh root) when
/// no `traceparent` is present.
#[must_use]
pub fn parent_context_from(
    traceparent: Option<&str>,
    tracestate: Option<&str>,
) -> opentelemetry::Context {
    let extractor = PairExtractor {
        traceparent,
        tracestate,
    };
    opentelemetry::global::get_text_map_propagator(|p| p.extract(&extractor))
}

/// Parent `span` on the trace context carried by a handler's incoming
/// `traceparent` / `tracestate` headers, so the span and its children join the
/// caller's trace across the workflow boundary. The receiving-side convenience
/// over [`parent_context_from`] — it keeps the `tracing-opentelemetry`
/// dependency in this one crate instead of every workflow handler. A no-op
/// (fresh root) when no `traceparent` is present.
pub fn set_span_parent(span: &tracing::Span, traceparent: Option<&str>, tracestate: Option<&str>) {
    use tracing_opentelemetry::OpenTelemetrySpanExt;
    // `set_parent` returns a `Result` as of tracing-opentelemetry 0.33; parenting
    // is best-effort telemetry, so a failure to attach is intentionally ignored.
    let _ = span.set_parent(parent_context_from(traceparent, tracestate));
}

#[cfg(test)]
mod label_tests {
    use super::{EmailOutcome, EmailStage, FunnelChannel, PairExtractor};
    use opentelemetry::propagation::Extractor;
    use std::collections::BTreeSet;

    #[test]
    fn email_stage_and_outcome_labels_are_distinct_bounded_values() {
        let stages: BTreeSet<&str> = [
            EmailStage::Received,
            EmailStage::Archive,
            EmailStage::Trigger,
            EmailStage::SenderGate,
            EmailStage::Summary,
            EmailStage::Delivery,
        ]
        .into_iter()
        .map(EmailStage::label)
        .collect();
        assert_eq!(stages.len(), 6);
        assert!(stages.contains("sender_gate"));
        let outcomes: BTreeSet<&str> = [
            EmailOutcome::Succeeded,
            EmailOutcome::Failed,
            EmailOutcome::Skipped,
            EmailOutcome::Confirmed,
            EmailOutcome::Unknown,
            EmailOutcome::Retry,
        ]
        .into_iter()
        .map(EmailOutcome::label)
        .collect();
        assert_eq!(outcomes.len(), 6);
        assert_eq!(FunnelChannel::Email.as_str(), "email");
    }

    #[test]
    fn the_pair_extractor_lists_only_present_trace_headers() {
        let both = PairExtractor {
            traceparent: Some("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
            tracestate: Some("vendor=value"),
        };
        assert_eq!(both.keys(), ["traceparent", "tracestate"]);
        assert_eq!(both.get("baggage"), None);
        let parent_only = PairExtractor {
            traceparent: Some("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
            tracestate: None,
        };
        assert_eq!(parent_only.keys(), ["traceparent"]);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn spaced_phone_numbers_and_employer_ids_read_as_sensitive() {
        assert!(super::contains_sensitive_text("call 702 555 0100 11"));
        assert!(super::contains_sensitive_text("ein 12-3456789"));
        assert!(!super::contains_sensitive_text("12-345678"));
        assert!(!super::contains_sensitive_text("70255501"));
    }

    #[test]
    fn the_sanitizing_subscriber_forwards_span_lifecycle_to_its_inner_subscriber() {
        use tracing_subscriber::layer::SubscriberExt;
        let subscriber = super::SanitizingSubscriber::new(
            tracing_subscriber::registry()
                .with(tracing_subscriber::fmt::layer().with_writer(std::io::sink)),
        );
        tracing::subscriber::with_default(subscriber, || {
            let outer = tracing::info_span!("outer", stage = tracing::field::Empty);
            outer.record("stage", "archive");
            let inner = tracing::info_span!("inner");
            inner.follows_from(&outer);
            let copy = inner.clone();
            {
                let _entered = copy.enter();
                assert_eq!(
                    tracing::Span::current()
                        .metadata()
                        .map(tracing::Metadata::name),
                    Some("inner")
                );
                super::set_span_parent(
                    &copy,
                    Some("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
                    Some("vendor=value"),
                );
            }
            drop(copy);
            drop(inner);
            assert!(outer.metadata().is_some());
        });
    }

    #[test]
    fn init_without_a_collector_installs_the_subscriber_and_exports_nothing() {
        if std::env::var_os(BOOT_CHILD).is_some() {
            let guard = super::init("navigator-synthetic");
            assert!(tracing::dispatcher::has_been_set());
            assert!(guard.tracer.is_none() && guard.meter.is_none() && guard.logger.is_none());
            assert!(super::current_trace_context_headers().is_empty());
            guard.shutdown();
            return;
        }
        let name = "init_without_a_collector_installs_the_subscriber_and_exports_nothing";
        let stdout = boot(name, &[]);
        assert!(
            stdout.contains("telemetry initialized (stdout only)"),
            "{stdout}"
        );
        assert!(stdout.contains("unknown"), "{stdout}");
        // An incomplete export contract keeps the logs and names what is missing.
        let endpoint = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9");
        let user = ("NAVIGATOR_OPENOBSERVE_USERNAME", "synthetic");
        let stdout = boot(name, &[endpoint, user]);
        assert!(
            stdout.contains("telemetry initialized (stdout only)"),
            "{stdout}"
        );
        assert!(
            stdout.contains("NAVIGATOR_OPENOBSERVE_PASSWORD"),
            "{stdout}"
        );
    }

    const BOOT_CHILD: &str = "NAVIGATOR_TELEMETRY_TEST_CHILD";

    /// `init` reads the process environment and installs process-wide state, so
    /// each boot runs in a child process of this test binary. Returns its stdout.
    fn boot(test: &str, environment: &[(&str, &str)]) -> String {
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([test, "--nocapture"])
            .env_remove("OTEL_EXPORTER_OTLP_ENDPOINT")
            .env_remove("OTEL_SERVICE_NAME")
            .env_remove("NAVIGATOR_RELEASE_TAG")
            .env_remove("NAVIGATOR_OPENOBSERVE_USERNAME")
            .env_remove("NAVIGATOR_OPENOBSERVE_PASSWORD")
            .env_remove("NAVIGATOR_OPENOBSERVE_ORGANIZATION")
            .env_remove("NAVIGATOR_OPENOBSERVE_STREAM")
            .env_remove("RUST_LOG")
            .env(BOOT_CHILD, "1")
            .envs(environment.iter().copied())
            .output()
            .expect("child process");
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        stdout
    }

    /// Every public recorder writes through the process-wide meter, so this
    /// is the one test that installs it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn the_public_recorders_emit_their_declared_series_through_the_global_meter() {
        use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        opentelemetry::global::set_meter_provider(provider.clone());

        super::record_trigger_fired("Archives", super::outcome::ACCEPTED);
        super::record_mcp_tool_called("create_person", super::mcp_outcome::ERROR);
        super::record_web_visit("/services", "US", "newsletter", "es", "2xx");
        super::record_email_stage(
            "synthetic-receipt",
            super::EmailStage::Archive,
            super::EmailOutcome::Retry,
            std::time::Duration::from_millis(250),
        );
        super::record_email_delivery_latency(-3.0);
        super::record_funnel_step(super::funnel_step::SENT);
        super::register_nightly_project_update();
        super::record_nightly_project_update(&[]);
        super::register_archives();
        super::record_archives_run(3, false);
        super::register_forgejo_controller();
        super::record_forgejo_tick("ok", 2);
        super::record_forgejo_repository("example/sample", 12.5, true);
        super::record_forgejo_run_finished(&super::ForgejoRunFinished {
            repository: "example/sample",
            workflow: "ci",
            event: "push",
            outcome: "success",
            queue_seconds: Some(1.0),
            duration_seconds: Some(2.0),
        });
        super::record_auth_sign_in(super::AuthProvider::Apple, super::auth_outcome::REFUSED);
        provider.force_flush().expect("metric flush");

        let finished = exporter.get_finished_metrics().expect("metric export");
        let series: std::collections::BTreeMap<String, String> = finished
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .map(|metric| (metric.name().to_owned(), format!("{:?}", metric.data())))
            .collect();
        let labelled = |name: &str, values: &[&str]| {
            assert!(
                series.contains_key(name),
                "{name} was not exported: {series:?}"
            );
            let rendered = &series[name];
            for value in values {
                assert!(rendered.contains(value), "{name} lacks {value}: {rendered}");
            }
        };
        labelled(super::TRIGGER_FIRED, &["service", "Archives", "accepted"]);
        labelled(super::MCP_TOOL_CALLED, &["tool", "create_person", "error"]);
        labelled(super::WEB_VISIT_COUNT, super::WEB_VISIT_ATTRIBUTE_KEYS);
        labelled(
            super::WEB_VISIT_COUNT,
            &["/services", "US", "newsletter", "es", "2xx"],
        );
        labelled("navigator.email.stage.completed", &["archive", "retry"]);
        labelled("navigator.email.stage.duration", &["0.25"]);
        // Clock skew never records a negative delivery latency.
        labelled("navigator.email.delivery.latency", &["sum: 0.0"]);
        assert!(!series["navigator.email.delivery.latency"].contains("-3"));
        labelled(super::FUNNEL_STEP, &["funnel.sent"]);
        // Registration starts every outcome at zero, so the first run after a
        // restart is an increase.
        labelled(super::NIGHTLY_PROJECT_UPDATE_RUN, &["clean", "degraded"]);
        labelled(super::ARCHIVES_RUN, &["clean", "failed"]);
        labelled(super::ARCHIVES_TABLE_WRITTEN, &["value: 3"]);
        labelled(super::FORGEJO_CONTROLLER_TICK, &["ok", "error"]);
        labelled(super::FORGEJO_RUNNER_ORPHAN_CLEANED, &["value: 2"]);
        labelled(
            super::FORGEJO_RUN_OLDEST_WAITING,
            &["example/sample", "12.5"],
        );
        labelled(super::FORGEJO_CD_MISSED, &["value: 1"]);
        labelled(super::FORGEJO_RUN_FINISHED, &["success"]);
        labelled(super::AUTH_SIGN_IN, &["apple", "refused"]);
        provider.shutdown().expect("metric provider shuts down");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_finished_forgejo_run_carries_only_the_bounded_keys() {
        use opentelemetry::metrics::MeterProvider as _;
        use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter(super::FORGEJO_METER);
        super::record_forgejo_run_finished_with_meter(
            &meter,
            &super::ForgejoRunFinished {
                repository: "example-firm/sample-estate",
                workflow: "cd.yml",
                event: "push",
                outcome: "failure",
                queue_seconds: Some(12.0),
                duration_seconds: Some(90.0),
            },
        );
        provider.force_flush().expect("metric flush");
        let metrics = exporter
            .get_finished_metrics()
            .expect("metric export succeeds");
        let mut names = Vec::new();
        for metric in metrics
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
        {
            names.push(metric.name().to_owned());
            let rendered = format!("{:?}", metric.data());
            assert!(
                rendered.contains("example-firm/sample-estate"),
                "{rendered}"
            );
            for refused in ["title", "branch", "message", "sha"] {
                assert!(!rendered.contains(refused), "{refused} in {rendered}");
            }
        }
        names.sort();
        assert_eq!(
            names,
            [
                super::FORGEJO_RUN_DURATION_SECONDS,
                super::FORGEJO_RUN_FINISHED,
                super::FORGEJO_RUN_QUEUE_SECONDS
            ]
        );
        provider.shutdown().expect("metric provider shuts down");
    }

    /// Captured log bytes, shared between a subscriber and its test.
    #[derive(Clone, Default)]
    struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Buf {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("buf").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buf {
        fn writer(&self) -> impl Fn() -> Self + 'static {
            let sink = self.clone();
            move || sink.clone()
        }

        fn text(&self) -> String {
            std::io::Write::flush(&mut self.clone()).expect("flush");
            String::from_utf8(self.0.lock().expect("buf").clone()).expect("capture is UTF-8")
        }
    }

    /// The debug form of the sum exported as `name`.
    fn rendered_sum(
        metrics: &[opentelemetry_sdk::metrics::data::ResourceMetrics],
        name: &str,
    ) -> String {
        use opentelemetry_sdk::metrics::data::{AggregatedMetrics, ResourceMetrics, ScopeMetrics};
        let metric = metrics
            .iter()
            .flat_map(ResourceMetrics::scope_metrics)
            .flat_map(ScopeMetrics::metrics)
            .find(|metric| metric.name() == name)
            .expect(name);
        let sum = matches!(metric.data(), AggregatedMetrics::U64(_));
        assert!(sum, "{name} is not a sum");
        format!("{:?}", metric.data())
    }

    fn logged_line(release: Option<&str>) -> serde_json::Value {
        let buf = Buf::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .event_format(crate::ReleaseJson::new(release.map(str::to_string)))
            .with_writer(buf.writer())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let _span = tracing::info_span!("work", service = "EmailSummary").entered();
            tracing::info!(outcome = "ok", "step done");
        });
        serde_json::from_str(&buf.text()).expect("one JSON line")
    }

    #[test]
    fn json_lines_carry_the_release_beside_event_and_span_fields() {
        let line = logged_line(Some("26.10.1"));
        assert_eq!(line["release"], "26.10.1");
        assert_eq!(line["fields"]["outcome"], "ok");
        assert_eq!(line["span"]["service"], "EmailSummary");
    }

    #[test]
    fn a_local_build_has_no_release_key() {
        assert!(logged_line(None).get("release").is_none());
        // A line that is not a JSON object is still written, without the key.
        assert_eq!(super::with_release("plain\n".into(), "26.10.1"), "plain\n");
    }

    use super::{
        build_export_providers, current_trace_context_headers, normalize_endpoint,
        otlp_export_config, parent_context_from, trace_context_headers, AuthEvent, AuthProvider,
        AuthSignInReason, FunnelChannel, FunnelEvent, OtlpExportConfig, SanitizingSubscriber,
        AUTH_SIGN_IN,
    };

    #[test]
    fn funnel_events_have_the_declared_fields_and_no_content_fields() {
        let output = Buf::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .without_time()
            .with_ansi(false)
            .with_writer(output.writer())
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            super::record_funnel_event(FunnelEvent::LeadCaptured {
                lead_id: "00000000-0000-0000-0000-000000000001",
                brand: "neon",
                source_path: "/services",
                sms_consent: false,
            });
            super::record_funnel_event(FunnelEvent::OfferAccepted {
                person_id: "00000000-0000-0000-0000-000000000002",
                project_id: "00000000-0000-0000-0000-000000000003",
                notation_id: "00000000-0000-0000-0000-000000000004",
                service_id: "llc-file",
                brand: "neon",
            });
            super::record_funnel_event(FunnelEvent::IntakeComplete {
                notation_id: "00000000-0000-0000-0000-000000000004",
                project_id: "00000000-0000-0000-0000-000000000003",
            });
            super::record_funnel_event(FunnelEvent::ReviewEntered {
                notation_id: "00000000-0000-0000-0000-000000000004",
                project_id: "00000000-0000-0000-0000-000000000003",
            });
            super::record_funnel_event(FunnelEvent::Sent {
                notation_id: "00000000-0000-0000-0000-000000000004",
                project_id: "00000000-0000-0000-0000-000000000003",
                channel: FunnelChannel::Signature,
            });
        });

        let rendered = output.text();
        let lines: Vec<serde_json::Value> = rendered
            .lines()
            .map(|line| serde_json::from_str(line).expect("funnel event is JSON"))
            .collect();
        assert_eq!(lines.len(), 5);
        for line in lines {
            let fields = line
                .get("fields")
                .and_then(serde_json::Value::as_object)
                .expect("JSON formatter nests event fields");
            for forbidden in ["address", "email", "name", "phone", "project_code"] {
                assert!(!fields.contains_key(forbidden), "forbidden field in {line}");
            }
        }
        assert!(rendered.contains("funnel.lead_captured"));
        assert!(rendered.contains("funnel.offer_accepted"));
        assert!(rendered.contains("funnel.intake_complete"));
        assert!(rendered.contains("funnel.review_entered"));
        assert!(rendered.contains("funnel.sent"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn funnel_metric_registers_and_increments_with_the_step_attribute() {
        use opentelemetry::metrics::MeterProvider as _;
        use opentelemetry_sdk::metrics::{
            data::AggregatedMetrics, InMemoryMetricExporter, SdkMeterProvider,
        };

        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter(super::FUNNEL_METER);

        super::record_funnel_step_with_meter(&meter, "funnel.review_entered");
        provider.force_flush().expect("metric flush");

        let metrics = exporter
            .get_finished_metrics()
            .expect("metric export succeeds");
        let metric = metrics
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .find(|metric| metric.name() == super::FUNNEL_STEP)
            .expect("funnel metric is registered");
        assert!(
            matches!(metric.data(), AggregatedMetrics::U64(_)),
            "funnel metric is not a sum"
        );
        let rendered = format!("{:?}", metric.data());
        assert!(rendered.contains("value: 1"), "counter value: {rendered}");
        assert!(
            rendered.contains("step") && rendered.contains("funnel.review_entered"),
            "counter attributes: {rendered}"
        );
        provider.shutdown().expect("metric provider shuts down");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_failed_archives_run_records_its_outcome_and_the_tables_it_wrote() {
        use opentelemetry::metrics::MeterProvider as _;
        use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};

        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter(super::ARCHIVES_METER);

        super::record_archives_run_with_meter(&meter, 7, true);
        provider.force_flush().expect("metric flush");

        let metrics = exporter
            .get_finished_metrics()
            .expect("metric export succeeds");
        let rendered = |name: &str| rendered_sum(&metrics, name);
        let run = rendered(super::ARCHIVES_RUN);
        assert!(run.contains("value: 1") && run.contains("failed"), "{run}");
        let written = rendered(super::ARCHIVES_TABLE_WRITTEN);
        assert!(written.contains("value: 7"), "{written}");
        provider.shutdown().expect("metric provider shuts down");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_nightly_run_with_failures_records_degraded_and_each_cause() {
        use opentelemetry::metrics::MeterProvider as _;
        use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};

        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter(super::NIGHTLY_PROJECT_UPDATE_METER);

        super::record_nightly_project_update_with_meter(
            &meter,
            &[("membership", "slack_name_taken", 21)],
        );
        provider.force_flush().expect("metric flush");

        let metrics = exporter
            .get_finished_metrics()
            .expect("metric export succeeds");
        let rendered = |name: &str| rendered_sum(&metrics, name);
        let run = rendered(super::NIGHTLY_PROJECT_UPDATE_RUN);
        assert!(
            run.contains("value: 1") && run.contains("degraded"),
            "{run}"
        );
        let children = rendered(super::NIGHTLY_PROJECT_UPDATE_CHILD_FAILED);
        assert!(
            children.contains("value: 21")
                && children.contains("membership")
                && children.contains("slack_name_taken"),
            "{children}"
        );
        provider.shutdown().expect("metric provider shuts down");
    }

    #[test]
    fn auth_events_have_the_declared_fields_and_no_identity_fields() {
        let output = Buf::default();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .without_time()
            .with_ansi(false)
            .with_writer(output.writer())
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            super::record_auth_event(AuthEvent::SignedIn {
                person_id: "00000000-0000-0000-0000-000000000001",
                provider: AuthProvider::Google,
                brand: "neon",
                first_link: true,
            });
            for reason in [
                AuthSignInReason::NoSubjectMatchNoEmail,
                AuthSignInReason::EmailUnmatched,
                AuthSignInReason::NotAdmitted,
                AuthSignInReason::TokenInvalid,
                AuthSignInReason::TenantNotAllowed,
                AuthSignInReason::AddressInUse,
            ] {
                super::record_auth_event(AuthEvent::SignInRefused {
                    provider: AuthProvider::Apple,
                    brand: "neon",
                    reason,
                });
            }
            super::record_auth_event(AuthEvent::SignInFailed {
                provider: AuthProvider::Apple,
                brand: "neon",
                error_class: super::AuthSignInFailure::Store,
            });
            super::record_auth_event(AuthEvent::LegacySubjectRelinked {
                provider: AuthProvider::Apple,
            });
        });

        let rendered = output.text();
        let lines: Vec<serde_json::Value> = rendered
            .lines()
            .map(|line| serde_json::from_str(line).expect("auth event is JSON"))
            .collect();
        assert_eq!(lines.len(), 9);
        for line in &lines {
            let fields = line
                .get("fields")
                .and_then(serde_json::Value::as_object)
                .expect("JSON formatter nests event fields");
            for key in fields.keys() {
                let key = key.to_ascii_lowercase();
                assert!(
                    !["email", "name", "sub", "subject", "address"]
                        .iter()
                        .any(|forbidden| key.contains(forbidden)),
                    "forbidden field key in {line}"
                );
            }
        }
        assert!(rendered.contains("auth.signed_in"));
        assert!(rendered.contains("auth.sign_in_refused"));
        assert!(rendered.contains("auth.sign_in_failed"));
        assert!(rendered.contains("auth.legacy_subject_relinked"));
        assert!(rendered.contains("no_subject_match_no_email"));
        assert!(rendered.contains("email_unmatched"));
        assert!(rendered.contains("not_admitted"));
        assert!(rendered.contains("token_invalid"));
        assert!(rendered.contains("tenant_not_allowed"));
        assert!(rendered.contains("address_in_use"));
        assert!(rendered.contains("store"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn auth_metric_registers_and_increments_with_provider_and_outcome_attributes() {
        use opentelemetry::metrics::MeterProvider as _;
        use opentelemetry_sdk::metrics::{
            data::AggregatedMetrics, InMemoryMetricExporter, SdkMeterProvider,
        };

        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter(super::AUTH_METER);

        super::record_auth_sign_in_with_meter(
            &meter,
            AuthProvider::Microsoft,
            super::auth_outcome::REFUSED,
        );
        provider.force_flush().expect("metric flush");

        let metrics = exporter
            .get_finished_metrics()
            .expect("metric export succeeds");
        let metric = metrics
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .find(|metric| metric.name() == AUTH_SIGN_IN)
            .expect("auth metric is registered");
        assert!(
            matches!(metric.data(), AggregatedMetrics::U64(_)),
            "auth metric is not a sum"
        );
        let rendered = format!("{:?}", metric.data());
        assert!(rendered.contains("value: 1"), "counter value: {rendered}");
        assert!(
            rendered.contains("provider")
                && rendered.contains("microsoft")
                && rendered.contains("outcome")
                && rendered.contains("refused"),
            "counter attributes: {rendered}"
        );
        provider.shutdown().expect("metric provider shuts down");
    }

    #[test]
    fn an_unset_endpoint_is_stdout_only() {
        assert_eq!(otlp_export_config(None, None, None, None, None), Ok(None));
    }

    #[test]
    fn a_complete_openobserve_contract_keeps_its_direct_credentials() {
        let config = otlp_export_config(
            Some("http://openobserve:5081".to_string()),
            Some("root@example.com".to_string()),
            Some("secret".to_string()),
            Some("navigator".to_string()),
            Some("default".to_string()),
        )
        .expect("complete OpenObserve configuration is valid")
        .expect("an endpoint enables export");

        assert_eq!(
            config,
            OtlpExportConfig::OpenObserve(super::OpenObserveExportConfig {
                endpoint: "http://openobserve:5081".into(),
                organization: "navigator".into(),
                stream: "default".into(),
                authorization: "Basic cm9vdEBleGFtcGxlLmNvbTpzZWNyZXQ=".into(),
            })
        );
        let metadata = config.metadata();
        assert_eq!(
            metadata
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            Some("Basic cm9vdEBleGFtcGxlLmNvbTpzZWNyZXQ=")
        );
        assert_eq!(
            metadata
                .get("organization")
                .and_then(|value| value.to_str().ok()),
            Some("navigator")
        );
        assert_eq!(
            metadata
                .get("stream-name")
                .and_then(|value| value.to_str().ok()),
            Some("default")
        );
    }

    #[test]
    fn an_endpoint_without_openobserve_values_is_a_plain_collector_contract() {
        let config = otlp_export_config(
            Some("http://otel-collector:4317".to_string()),
            None,
            None,
            None,
            None,
        )
        .expect("a plain collector endpoint is valid")
        .expect("an endpoint enables export");

        assert!(matches!(
            &config,
            OtlpExportConfig::Collector { endpoint } if endpoint == "http://otel-collector:4317"
        ));
        assert!(config.metadata().is_empty());
    }

    #[test]
    fn a_partial_openobserve_contract_is_refused() {
        let error = otlp_export_config(
            Some("http://openobserve:5081".to_string()),
            Some("root@example.com".to_string()),
            None,
            Some("navigator".to_string()),
            Some("default".to_string()),
        )
        .expect_err("an endpoint without complete credentials must not export");

        assert!(error.contains("NAVIGATOR_OPENOBSERVE_PASSWORD"));
    }

    /// A single OpenObserve value is still a partial contract.
    ///
    /// This is the boundary the plain-collector branch is one step away from:
    /// it reads "no OpenObserve values at all" as a collector, so the very
    /// next case — exactly one value, which is what a half-applied Secret or
    /// a typo'd key looks like — is the one that must not be mistaken for a
    /// collector and exported unauthenticated. Each of the four is checked,
    /// because the count is what decides and any one of them must trip it.
    #[test]
    fn a_single_openobserve_value_is_still_a_partial_contract() {
        let endpoint = || Some("http://openobserve:5081".to_string());
        let set = || Some("only-one".to_string());

        for (name, config) in [
            (
                "NAVIGATOR_OPENOBSERVE_USERNAME",
                otlp_export_config(endpoint(), set(), None, None, None),
            ),
            (
                "NAVIGATOR_OPENOBSERVE_PASSWORD",
                otlp_export_config(endpoint(), None, set(), None, None),
            ),
            (
                "NAVIGATOR_OPENOBSERVE_ORGANIZATION",
                otlp_export_config(endpoint(), None, None, set(), None),
            ),
            (
                "NAVIGATOR_OPENOBSERVE_STREAM",
                otlp_export_config(endpoint(), None, None, None, set()),
            ),
        ] {
            let error =
                config.expect_err("one OpenObserve value must never export as a plain collector");
            assert!(
                !error.contains(name),
                "{name} is the value that was set; the error must name the missing three"
            );
        }
    }

    /// Whitespace is not configuration.
    ///
    /// `required_config_value` already treats a blank value as missing, so a
    /// contract of four blanks has to reach the collector branch rather than
    /// the error branch — otherwise a Secret projected with an empty key
    /// turns a working collector export into stdout-only.
    #[test]
    fn blank_openobserve_values_are_a_plain_collector_contract() {
        let config = otlp_export_config(
            Some("http://otel-collector:4317".to_string()),
            Some("  ".to_string()),
            Some(String::new()),
            Some("\t".to_string()),
            Some(String::new()),
        )
        .expect("blank OpenObserve values are absent, not partial")
        .expect("an endpoint enables export");

        assert!(matches!(config, OtlpExportConfig::Collector { .. }));
    }

    #[test]
    fn normalize_endpoint_treats_unset_empty_and_blank_as_no_export() {
        assert_eq!(normalize_endpoint(None), None);
        assert_eq!(normalize_endpoint(Some(String::new())), None);
        assert_eq!(normalize_endpoint(Some("   ".to_string())), None);
    }

    #[test]
    fn normalize_endpoint_keeps_a_real_endpoint() {
        assert_eq!(
            normalize_endpoint(Some("http://openobserve:5081".to_string())),
            Some("http://openobserve:5081".to_string())
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn email_metrics_have_bounded_labels_and_record_stage_duration() {
        use opentelemetry::metrics::MeterProvider as _;
        use opentelemetry_sdk::metrics::{InMemoryMetricExporter, SdkMeterProvider};
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let meter = provider.meter("navigator.email");
        super::record_email_stage_with_meter(&meter, "delivery", "confirmed", 0.25);
        provider.force_flush().expect("flush");
        let metrics = exporter.get_finished_metrics().expect("metrics");
        let metrics: Vec<_> = metrics
            .iter()
            .flat_map(opentelemetry_sdk::metrics::data::ResourceMetrics::scope_metrics)
            .flat_map(opentelemetry_sdk::metrics::data::ScopeMetrics::metrics)
            .collect();
        assert_eq!(metrics.len(), 2);
        for metric in metrics {
            let data = format!("{:?}", metric.data());
            assert!(data.contains("delivery") && data.contains("confirmed"));
            assert!(!data.contains("receipt_id"));
            if metric.name() == "navigator.email.stage.duration" {
                assert_eq!(metric.unit(), "s");
                assert!(data.contains("0.25"));
            } else {
                assert_eq!(metric.name(), "navigator.email.stage.completed");
                assert!(data.contains("value: 1"));
            }
        }
        provider.shutdown().expect("shutdown");
    }

    /// Building the three providers must not open a connection (tonic connects
    /// lazily), so this constructs them against an unreachable endpoint and
    /// shuts them down — proving the export path wires logs alongside traces +
    /// metrics with no network.
    ///
    /// **Must run on a multi-thread runtime.** The batch span/log processors
    /// and the periodic metric reader each own a background flush task on the
    /// Tokio runtime; `shutdown()` blocks until that task acknowledges. On the
    /// default current-thread `#[tokio::test]` runtime the blocking shutdown
    /// starves the very task it waits on — a deadlock. Two worker threads let
    /// the flush task make progress while shutdown blocks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn export_providers_build_all_three_signals_offline() {
        std::env::set_var(
            "OTEL_RESOURCE_ATTRIBUTES",
            "k8s.pod.name=telemetry-test-pod,service.instance.id=telemetry-test-pod",
        );
        let config = otlp_export_config(
            Some("http://127.0.0.1:5081".to_string()),
            Some("root@example.com".to_string()),
            Some("secret".to_string()),
            Some("navigator".to_string()),
            Some("default".to_string()),
        )
        .expect("complete test config is valid")
        .expect("test endpoint enables export");
        let providers = build_export_providers(&config, "telemetry-test", Some("26.6.23"));
        assert_eq!(
            providers
                .resource
                .get(&opentelemetry::Key::new("k8s.pod.name"))
                .map(|value| value.to_string()),
            Some("telemetry-test-pod".to_string())
        );
        // All three signals are present; shutting down flushes (no-op here,
        // nothing batched) without panicking or requiring a live OpenObserve.
        let _ = providers.tracer.shutdown();
        let _ = providers.meter.shutdown();
        let _ = providers.logger.shutdown();
        std::env::remove_var("OTEL_RESOURCE_ATTRIBUTES");
    }

    /// The same three providers build from the plain collector contract.
    ///
    /// This is the contract every deployed binary now uses — the OpenObserve
    /// branch is the exception — so the empty metadata map has to survive the
    /// exporter builders' `expect`s for all three signals, not just compile.
    ///
    /// Multi-thread for the reason the OpenObserve case above documents.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn export_providers_build_all_three_signals_for_a_collector() {
        let config = otlp_export_config(
            Some("http://127.0.0.1:4317".to_string()),
            None,
            None,
            None,
            None,
        )
        .expect("a collector endpoint is a valid contract")
        .expect("test endpoint enables export");
        assert!(matches!(config, OtlpExportConfig::Collector { .. }));

        let providers = build_export_providers(&config, "telemetry-test", None);
        // The guard flushes and shuts down all three providers.
        super::TelemetryGuard {
            tracer: Some(providers.tracer),
            meter: Some(providers.meter),
            logger: Some(providers.logger),
        }
        .shutdown();
    }

    /// The cross-service propagation contract, fully offline: a known span
    /// context injects to a well-formed W3C `traceparent`, and extracting that
    /// header back yields a parent context with the SAME trace id. This is the
    /// invariant `workflows::trigger` (inject) and the `Archives` / `Notation`
    /// handlers (extract) depend on across the workflow boundary.
    #[test]
    fn trace_context_round_trips_through_w3c_headers() {
        use opentelemetry::trace::{
            SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState,
        };

        // Without an explicit propagator the global default is a no-op; set the
        // W3C propagator so inject/extract actually run.
        opentelemetry::global::set_text_map_propagator(
            opentelemetry_sdk::propagation::TraceContextPropagator::new(),
        );

        let trace_id = TraceId::from_bytes([
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
            0x0f, 0x10,
        ]);
        let span_id = SpanId::from_bytes([0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18]);
        let sc = SpanContext::new(
            trace_id,
            span_id,
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        );
        let cx = opentelemetry::Context::new().with_remote_span_context(sc);

        let headers = trace_context_headers(&cx);
        let traceparent = headers
            .iter()
            .find(|(k, _)| k == "traceparent")
            .map(|(_, v)| v.as_str());
        assert!(traceparent.is_some(), "traceparent must be injected");
        let tp = traceparent.unwrap();
        // W3C shape: version-traceid-spanid-flags, and it carries our ids.
        assert!(tp.starts_with("00-"), "W3C version prefix: {tp}");
        assert!(
            tp.contains("0102030405060708090a0b0c0d0e0f10"),
            "carries the trace id: {tp}"
        );

        let parent = parent_context_from(traceparent, None);
        assert_eq!(
            parent.span().span_context().trace_id(),
            trace_id,
            "extracted parent must share the injected trace id"
        );
        assert!(
            parent.span().span_context().is_remote(),
            "extracted context is a remote parent"
        );
    }

    /// With no active span (and the no-op default propagator path), the current
    /// helper returns no headers — the graceful-degradation property that keeps
    /// dev/CI/OSS forks zero-cost and never attaches a malformed header.
    #[test]
    fn current_headers_empty_without_an_active_span() {
        assert!(current_trace_context_headers().is_empty());
    }

    fn emit_synthetic_records() {
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            email = "client@example.com",
            "unsafe email must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            phone = "+1 (212) 555-0199",
            "unsafe phone must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            government_id = "123-45-6789",
            "unsafe government id must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            "unsafe message client@example.com must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            "unsafe message +1 (212) 555-0199 must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            "unsafe message government id 123-45-6789 must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            body = "CONFIDENTIAL CLIENT AGREEMENT: the party shall indemnify the client.",
            "unsafe document body must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            source_path = "/services?utm_source=campaign",
            "unsafe source path must not be exported"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            source_path = "/services",
            "safe source path survives unchanged"
        );
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            "CONFIDENTIAL CLIENT AGREEMENT: the party shall indemnify the client."
        );
        for marker in [
            "attorney-client privilege",
            "a contract term",
            "the document packet",
            "the defendant answered",
            "exhibit list",
            "the plaintiff filed",
            "the party shall appear",
            "first line\nsecond line",
            &"x".repeat(161),
        ] {
            tracing::info!(
                person_id = "opaque-person-id",
                outcome = "accepted",
                "{marker}"
            );
        }
        tracing::info!(
            person_id = "opaque-person-id",
            outcome = "accepted",
            "approved telemetry survives unchanged"
        );
        super::record_email_stage(
            "00000000-0000-0000-0000-000000000001",
            super::EmailStage::Delivery,
            super::EmailOutcome::Confirmed,
            std::time::Duration::from_millis(250),
        );
    }

    fn assert_safe_output(rendered: &str) {
        assert!(!rendered.contains("client@example.com"));
        assert!(!rendered.contains("212"));
        assert!(!rendered.contains("123-45-6789"));
        assert!(!rendered.contains("CONFIDENTIAL CLIENT AGREEMENT"));
        assert!(!rendered.contains("attorney-client privilege"));
        assert!(!rendered.contains("a contract term"));
        assert!(!rendered.contains("the document packet"));
        assert!(!rendered.contains("the defendant answered"));
        assert!(!rendered.contains("exhibit list"));
        assert!(!rendered.contains("the plaintiff filed"));
        assert!(!rendered.contains("the party shall appear"));
        assert!(!rendered.contains("second line"));
        assert!(!rendered.contains(&"x".repeat(161)));
        assert!(!rendered.contains("unsafe source path must not be exported"));
        assert!(rendered.contains("safe source path survives unchanged"));
        assert!(rendered.contains("opaque-person-id"));
        assert!(rendered.contains("accepted"));
        assert!(rendered.contains("approved telemetry survives unchanged"));
        assert!(rendered.contains("email pipeline stage completed"));
        assert!(rendered.contains("receipt_id") && rendered.contains("confirmed"));
        assert_eq!(
            rendered
                .matches("approved telemetry survives unchanged")
                .count(),
            1
        );
    }

    #[test]
    fn direct_export_subscriber_rejects_unsafe_values_but_keeps_safe_fields() {
        use tracing_subscriber::layer::SubscriberExt;

        let stdout = Buf::default();
        let openobserve = Buf::default();
        // `without_time` keeps the wall clock out of the rendered lines: the
        // formatter's default timestamp carries sub-second digits, and the
        // `212` assertion below would otherwise trip whenever those digits
        // happened to contain it.
        let stdout_layer = tracing_subscriber::fmt::layer()
            .json()
            .without_time()
            .with_writer(stdout.writer())
            .with_target(false);
        let openobserve_layer = tracing_subscriber::fmt::layer()
            .json()
            .without_time()
            .with_writer(openobserve.writer())
            .with_target(false);
        let subscriber = SanitizingSubscriber::new(
            tracing_subscriber::registry()
                .with(stdout_layer)
                .with(openobserve_layer),
        );

        tracing::subscriber::with_default(subscriber, emit_synthetic_records);

        for rendered in [stdout.text(), openobserve.text()] {
            assert_safe_output(&rendered);
        }
    }

    #[test]
    fn init_with_a_collector_exports_all_three_signals_and_stamps_the_release() {
        const NAME: &str = "a line from the exporting process";
        if std::env::var_os(BOOT_CHILD).is_some() {
            let runtime = tokio::runtime::Runtime::new().expect("runtime");
            let _entered = runtime.enter();
            let guard = super::init("navigator-default");
            assert!(guard.tracer.is_some() && guard.meter.is_some() && guard.logger.is_some());
            tracing::info!("{NAME}");
            // Nothing listens on the collector's port, so skip the final flush.
            std::mem::forget(guard);
            return;
        }
        let stdout = boot(
            "init_with_a_collector_exports_all_three_signals_and_stamps_the_release",
            &[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:9"),
                ("OTEL_SERVICE_NAME", "navigator-synthetic"),
                ("NAVIGATOR_RELEASE_TAG", "26.10.1"),
            ],
        );
        let lines: Vec<serde_json::Value> = stdout
            .lines()
            .filter_map(|line| serde_json::from_str(line.get(line.find('{')?..)?).ok())
            .collect();
        let started = lines
            .iter()
            .find(|line| line["fields"]["service"] == "navigator-synthetic")
            .expect("the boot line names the service");
        assert_eq!(started["release"], "26.10.1");
        assert!(lines.iter().any(|line| line["fields"]["message"] == NAME));
    }
}
