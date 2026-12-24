---
name: observability
description: >-
  Add or diagnose telemetry, triggers, OTel, and BigQuery logging. Record identifiers and counts; exclude client
  content.
---

# Observability

**Identifiers and counts, never content.** A span attribute, metric label, or log field may carry a `notation_id`, a
`service` name, an `outcome`, a duration, or an HTTP status. It never carries a client name, an answer body, an email
address, or a document body. Telemetry leaves the firm's trust boundary; privileged client content does not. This is a
standing engineering- and legal-council order. When in doubt, log the id and look the rest up.

## The seam

Every service binary calls `telemetry::init("navigator-<name>")` once in `main` and **holds the returned guard to the
end of `main`**: the drop flushes batched export, which short-lived trigger jobs need. Never hand-roll
`tracing_subscriber` in a binary.

- `OTEL_EXPORTER_OTLP_ENDPOINT` **unset**: human `fmt` logs to stdout, no OTLP, zero cost (dev, CI, forks).
- **Set**: JSON logs to stdout (Cloud Logging parses them) **plus** OTLP traces and metrics to the collector.

Every JSON stdout line carries `release` (the Navigator version, e.g. `26.10.1`, from `NAVIGATOR_RELEASE_TAG`); OTLP
carries it as `service.version`. Filter with `jsonPayload.release="26.10.1"` to tie a log line to its code. A local
build omits it.

To wire a new binary, add `telemetry.workspace = true`, then bind the guard to a name in `main` (never `let _ =`, which
drops it instantly):

```rust
let _telemetry = telemetry::init("navigator-<name>");
```

Seven service binaries wire the seam: `web`, `workflows-service`, the four `*-trigger` jobs, and `redirect`. The
interactive CLIs, `cli` (navigator) and `navigator-lsp`, do **not**: their output is for a human at a terminal or an LSP
client over stdio. Wire every new service binary; leave a new CLI stdout-only.

## Instrumenting work

- Instrument the **one shared chokepoint**, not N call sites. Workflow triggers are instrumented once in
  `workflows::start_workflow` (span `workflow.trigger`, metric `navigator.workflow.trigger.fired{service,outcome}`).
- Both agent surfaces over the shared tool catalog are instrumented at their dispatch chokepoint: A2A in `portal::a2a`
  (audit spans), and `/app/mcp` in `mcp::server::handle_tools_call` (span `mcp.tool.call`, metric
  `navigator.mcp.tool.called{tool,outcome}`). Record tool name and outcome only, never the `arguments`.
- Spans: `#[tracing::instrument(skip(secret_or_body), fields(service = ..., key = ...))]`. Skip bodies and tokens.
- Metrics: model new ones on `telemetry::record_trigger_fired(service, outcome)`. Create the counter from
  `opentelemetry::global::meter(...)` and add `KeyValue` labels that are ids or enums only. The global meter is a no-op
  when OTLP is off.
- Events: `tracing::error!(service, status = code, "…")`. Fields are ids and counts; the message names the condition.

## Where it lands

Logs go to Cloud Logging and a **BigQuery sink**. Traces and metrics go to Cloud Trace and Monitoring via the **OTel
Collector**, whose **fail-closed redaction processor** (`allow_all_keys: false`) is the last line enforcing the
no-content rule. Telemetry is the operational half; the Iceberg archive is the data half. The landing map, sink, and
collector config live in [`docs/observability.md`](../../../docs/observability.md#where-it-lands-direct-openobserve).

**Locally**, OTLP export goes to an in-cluster **OpenObserve**. `hudson dev up` wires host and in-cluster `web` to it
and writes the UI URL, OTLP endpoint, credentials, organization, and stream into `.devx/env`, on per-worktree ports. To
see what you emitted, follow
[`docs/observability.md`](../../../docs/observability.md#seeing-telemetry-locally-openobserve).

## Debugging a missing periodic job

1. **`hudson ops doctor`**: names any trigger Job wedged in `ImagePullBackOff` or `CrashLoopBackOff`, or
   active too long (under a `CronJob`'s `concurrencyPolicy: Forbid`, that silently skips every run), and any unready
   workload, each with the exact `kubectl` fix.
2. **BigQuery or logs**: query `navigator.workflow.trigger.fired` by `service` and `outcome`. `rejected status=401` is a
   stale DBOS ingress bearer token; `transport_error` is a hung or unreachable ingress.
3. **DBOS workflow status in PostgreSQL**: did the executor run it, and which step failed.
4. **`Heartbeat` Slack line** (six-hourly, DBOS in `web`): its absence means durable execution itself may be down. A
   warning line under it names each `CronJob` trigger that is overdue.

See [`docs/durable-workflows.md`](../../../docs/durable-workflows.md) for the durable-execution model.
