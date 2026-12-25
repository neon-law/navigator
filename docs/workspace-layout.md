# Workspace layout

The repository is one Cargo workspace. `Cargo.toml` is the authoritative member list. This page places each crate; the
`//!` header at the top of a file [places that file](rust-programming.md#say-where-a-file-fits).

- Rust owns the server, rules, notation/templates, workflows, forms, billing, storage, authorization, persistence, and
  CLI. `navigator` owns every machine-bound flow; add no shell scripts or Makefile.
- Rust owns browser presentation too, through Dioxus. There is no Node or pnpm workspace.
- Generated PDFs use Typst and transactional email uses server-rendered string templates.
- `portal` is the mountable Axum application. The `neon` brand crate publishes the public face
  over it; the binary is the site.
- `workflows` defines workflow submission. `workflows-service` hosts DBOS, and `archives` and `billing-workflows`
  implement workflow steps.
- `word` renders a Markdown notation to `.docx` and reads a Navigator-exported package back into that Markdown.
- `features` uses its custom Cucumber harness and runs with `cargo test -p features`.

## The browser surface

Dioxus renders every page:

- `webapp` holds the Dioxus component tree. `portal` server-side renders it through `dioxus-server`, and
  `hudson dev build-webapp` compiles the same crate to `wasm32-unknown-unknown` for the same-origin client bundle that
  hydrates the server-rendered markup.
- `views` keeps presentation-neutral data and helpers — branding, content loading, notation filling — shared by
  `portal`, the CLI, and the workers.
- `server/public` holds the stylesheets and the few vendored scripts that pages load directly.

`neon` serves the firm at `www.guiebshook.com` in production and the sample-matter staging site at `www.neonlaw.com`.
The binary serves exactly one face, so no runtime flag can point a deployment at another entity's public surface.

A brand crate owns that face outright: its marketing copy (the English catalog under `locales/en/<brand-key>/`), its
page compositions, and its path table all live in the crate whose binary publishes them. See
[`marketing-copy.md`](marketing-copy.md). `portal` owns everything underneath — the authenticated application, the JSON
API, the anonymous protocol ingress, and the Dioxus router constructors a brand composes. The line is the domain:
`cli/tests/brand_crate_dependencies.rs` lets a brand name `portal`, `views`, `webapp`, and `telemetry`, and fails the
build if one reaches for `store`, `workflows`, or the auth machinery. A page that needs a gate wraps itself in
`portal::gated` rather than composing an authorization layer of its own.

`web` binds `3001`. OpenObserve owns the worktree-selected UI port (5080 by default).

## The inbox slice

The omnichannel inbox is the store → portal → webapp slice with the widest surface: `store/src/inbox.rs` (plus
`inbox_triage.rs`) owns the PostgreSQL accessors, `portal/src/inbound_email.rs` and `lawyer_mailbox.rs` own the SendGrid
Inbound Parse seams, `portal/src/email_threads.rs` and `portal/src/inbox.rs` own the authenticated APIs, and
`webapp/src/inbox.rs` and `webapp/src/inbox_triage.rs` own the Dioxus routes under `/app/inbox`. Inbound email resolves
its sender to a Person at ingest and persists that association; automation writes identity and Relationship Log rows,
never typed graph edges. [`omnichannel-inbox`](../.agents/skills/omnichannel-inbox/SKILL.md) maps the modules; [the
email docs](email-events-pipeline.md) cover the outbound event pipeline and summary workflow.

## Adding a new crate

A new Cargo member must also enter every affected `images/Containerfile.*` `COPY` list. See
[`durable-workflows.md`](durable-workflows.md) and [`rust-programming.md`](rust-programming.md).

`portal::bootstrap` owns authenticated, protocol, and operational routes; a host supplies public routes as
`Router<AppState>`. Sites share the application and docs but keep public marketing routes disjoint. White-label hosts
use the same seam.
