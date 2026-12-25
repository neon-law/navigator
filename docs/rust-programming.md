# Rust programming

Navigator is application code. The public Rust guides come first; advice for published library APIs is advisory.

- [Rust Style Guide](https://doc.rust-lang.org/style-guide/) and the [rustfmt
  reference](https://rust-lang.github.io/rustfmt/)
- [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/)
- [Clippy lint index](https://rust-lang.github.io/rust-clippy/master/)
- [The Rust Programming Language](https://doc.rust-lang.org/book/), [Rust by
  Example](https://doc.rust-lang.org/rust-by-example/), the [async book](https://rust-lang.github.io/async-book/), and
  the [edition guide](https://doc.rust-lang.org/edition-guide/)
- [Google's Rust Style Guide](https://google.github.io/styleguide/rustguide.html), secondary; see [where we
  differ](#where-we-differ-from-google)

## Workspace defaults

- Write new code in Rust. SQL migrations, Rego policy, stylesheets, and deployment YAML keep their own formats. Fix a
  defect in an existing shell, Ruby, or JavaScript file in place; put new logic in `navigator`, `hudson`, or `webapp`.
- `rust-toolchain.toml` and the workspace `Cargo.toml` set the toolchain, edition, and lints. Every member
  crate declares `[lints] workspace = true`.
- `unsafe_code = "forbid"`; clippy pedantic runs with `-D warnings`. When a lint can enforce a rule, enable the lint
  instead of adding prose.
- The stack is Tokio, Axum, and PostgreSQL through SQLx. New models use relational tables and ordered migrations.
  Write through [domain accessors](storage-models.md). See [PostgreSQL tooling](postgres-tooling.md).

## Local edit loop

Use `cargo build -p cli` for the Navigator CLI and `cargo build -p desktop` for the macOS desktop app.

## Error handling

- Libraries return typed `thiserror` enums. Binaries return `anyhow::Result<T>` with context at the boundary. HTTP
  handlers return their own typed error implementing `IntoResponse` (`ApiError` in `portal/src/api.rs`, `WebhookError`
  in `portal/src/esignature_webhook.rs`). Public signatures never use `Box<dyn Error>`.
- Outside `main` and tests, no `unwrap` or `panic!`; `expect("invariant: …")` only when a reader can verify the
  invariant in one line.
- Destructure with `if let` or `let … else`; never check then unwrap. Parse external JSON into a typed struct instead
  of unwrapping its shape.

## Types and modules

- Newtypes for cross-module ids, enums for meaningful state, `Option<T>` over sentinels, and borrowed inputs when
  ownership is unnecessary.
- A public function returns a named struct, not a tuple, when two fields share a type.
- One concept per file, named for its primary item. Re-export with `mod` plus `pub use`.

## Say where a file fits

Every Rust file outside a test module opens with a `//!` header. A reader who opens only that file learns:

1. **What it owns:** the one concept, by its [glossary](glossary/README.md) name.
2. **Where it sits:** its layer, and the modules that call it or that it calls, as intra-doc links such as
   [`crate::inbox`].
3. **What it leaves to a neighbor,** when a reader could reasonably look for it here.

```rust
//! The triage row for one inbound Message: its privilege label and its suggested Project.
//!
//! [`crate::inbox`] owns the Conversation and its Messages. The portal's inbox API calls this module, and
//! `webapp/src/inbox_triage.rs` renders the result.
```

Three sentences usually suffice. Add a header to a file you change that lacks one, and correct a header your change
makes false. A crate's `lib.rs` header maps its modules; [`workspace-layout.md`](workspace-layout.md) maps the crates.

## Do not repeat yourself

- Before writing a helper, look for it in the standard library, then in the workspace with `spannercg explore <words>`
  (see [the code graph](code-graph.md)). Extend the one that exists.
- Each rule, constant, query, and validation has one owner. Put it in the lowest crate every caller already depends on.
- Merge copies that must change together. Leave alone code that only looks alike: two rules that can change separately
  are two rules.
- Write a function before a macro. Call the function itself instead of adding a wrapper that only forwards.
- Prose follows the same rule. State a fact in one document or header and link to it from the others.

## Comments describe the present

- Comments, docs, and tests state the current contract. Git holds the history. Remove old paths, flags, aliases,
  examples, README rows, and tests with the feature they served.
- Keep the rationale for a live invariant or migration, and guards for current behavior such as required redirects,
  `404`s, or removed columns.

## Async and concurrency

- Prefer `async fn` and structured concurrency. A bare `tokio::spawn` needs an owner and a cancellation path. Bound
  channels; reserve `unbounded_channel` for in-process control planes. Never hold a `std::sync::Mutex` guard across
  `.await` (clippy `await_holding_lock`). Use `spawn_blocking` for blocking work and timeouts around external calls.
- A poisoned `std::sync::Mutex` is a bug; `.lock().expect("…")` propagates it. Recover with `PoisonError::into_inner`
  only where every write leaves the data valid, and say why in a comment.

DBOS workflow code follows the [durability rules](dbos-durability.md).

## Axum

- Extend the existing router with typed extractors and explicit state. Keep authorization beside the existing helpers.
  New `/app/...` routes follow [`access-model.md`](access-model.md) and embedded Rego; hidden lawyer-only routes return
  `404`.
- Body-consuming extractors (`Json`, `Form`, multipart) go last in a handler's arguments; a body is consumed once.
  `5xx` responses log via `tracing` before returning; `4xx` responses do not.

## The store

- A new application table is relational and named from the glossary. It starts as one top-level `store::<table>`
  module, with an ordered migration under `store/postgres/migrations/` and the matching `store/postgres/schema.sql`
  update in the same commit. Every write maintains `inserted_at` / `updated_at`. Re-seeding inserts missing rows
  idempotently and never updates live production rows.

## Service lifecycle

- Long-running binaries initialize dependencies before serving, hold the telemetry guard through `main`, and use
  `portal::hosting::shutdown_signal`. Liveness never probes downstreams; readiness performs the required dependency
  round-trips.

## Testing

- Tests ship with the implementation. Unit tests live beside the code; integration tests under `<crate>/tests/`. Use
  `#[tokio::test]`, `assert_cmd`/`predicates` for CLI smoke tests, and snapshots for stable HTML/JSON shapes. Durable
  workflow changes need replay-aware coverage.
- An `assert!` carries a message when its expression does not name the case under test.
- Run focused tests while implementing. Before a PR, run `navigator validate`, or `cargo run -p cli --quiet --
  validate` when `navigator` is not on `PATH`. CI runs the workspace suite.

## Coverage

CI requires 100% line coverage on the required source scope: every measured workspace file except the live KIND and
browser drivers named in `.github/workflows/ci.yml` and the files listed in `.github/coverage-baseline-exclusions.txt`.
A new, moved, or renamed file is in the scope.

- Never lower `required_line_coverage`, add an exclusion, widen the live-driver list, or turn coverage off for an item.
  Remove a file's exclusion when its lines are covered.
- Cover a missed line with a test of the behavior it serves, or delete the line when nothing can reach it. A test that
  runs a line and asserts nothing about it does not count.
- "Only happens live" is a missing seam. Pass in the client, clock, or renderer, and make the fake fail.
- Each closure counts as its own function, so a `with_context(|| …)` needs a test that makes the call fail.
- Do not give a function separate `#[cfg(test)]` and `#[cfg(not(test))]` bodies. The production body can never run
  under test.
- A test passes every time. Fix a flaky test at its cause; add no retry, sleep, or wider tolerance.

When the floor fails, CI prints each missed line as `file:line`. To list one crate's missed lines while writing:

```bash
cargo llvm-cov nextest -p <crate> --json --output-path target/coverage.json
ruby .github/scripts/missed-lines.rb target/coverage.json .github/coverage-baseline-exclusions.txt "$PWD/"
```

This run sees only that crate's own tests, so lines that another crate's tests cover are listed too. CI's workspace
total decides.

## Refactoring

A refactor changes structure and leaves behavior alone. It earns its place by removing a duplicate, deleting dead code,
or making a file easier to place.

1. **Prove the behavior first.** Run the tests that cover the code. If a path you will move has no test, write that
   test and see it pass before the change.
2. **Know who depends on it.** Run `spannercg callers <symbol>` and `spannercg impact <symbol>`.
3. **Take one step per commit:** one move, extraction, merge, or deletion. A behavior change goes in its own commit
   with its own test.
4. **Keep the assertions.** A refactor may move a test or change how it is set up. If an assertion has to change, so
   did the behavior.
5. **Finish the seam.** Migrate every caller and delete the old path in the same change, with the types, fixtures,
   tests, copy, and docs only it used. `git grep` for the old name finds no obsolete reference.
6. **Update the headers** of the files that gained or lost a responsibility.
7. **Hold coverage at 100%.** Moving code out of an excluded file puts it in the required scope, so cover it in the
   same change. Deleting a test needs the lines it covered to stay covered or go with it.

Stop when the next step needs a new abstraction with one caller, or a decision the code does not settle.
[`random-refactor`](../.agents/skills/random-refactor/SKILL.md) applies these steps to one file.

## Dependencies and assets

- `cargo update` refreshes the lockfile; `cargo upgrade` changes requirements and needs explicit review. Update crates
  and vendored assets separately. Follow the [design system’s asset rules](design.md) for browser dependencies.

## Where we differ from Google

- `Arc<dyn Trait>` with `#[async_trait]` is the test-fake seam; it needs no justification.
- Async is the default. Google's async ban is Chromium-specific.
- Builders may accept `impl Into<String>`.
- Internal types skip `#[non_exhaustive]`: a new variant should break every match.
- `mod.rs` and `foo.rs` beside `foo/` may hold code.
- Error and panic sections in doc comments are optional (`missing_errors_doc`, `missing_panics_doc`).

## Before committing Rust

```bash
cargo fmt
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run -p <crate>
```

Report the exact gate you ran. Prefer failure-only output:

- `cargo nextest run`: `.config/nextest.toml` prints failures only. `features` uses its own harness; run it with
  `cargo test -p features`.
- `cargo build -q --message-format short`; use full diagnostics only when their rendered context is needed.
