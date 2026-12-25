---
name: rust
description: >-
  Apply workspace Rust rules when writing or refactoring Rust: public APIs, errors, modules, file headers, shared
  helpers, tests and coverage, binaries, runtimes, or production panic and unsafe behavior.
---

# Rust guardrails

- **Write new code in Rust.** Put new logic in the workspace, not in a new shell, Ruby, Python, or JavaScript file.
- **Open every file with where it fits.** A `//!` header names what the file owns, its layer and neighbors, and what
  it leaves to them. See [Say where a file fits](../../../docs/rust-programming.md#say-where-a-file-fits).
- **Do not repeat yourself.** Search the standard library and the code graph before writing a helper, and give each
  rule one owner. See [Do not repeat yourself](../../../docs/rust-programming.md#do-not-repeat-yourself).
- **Keep line coverage at 100%.** Cover the behavior or delete the line; never add an exclusion or lower the floor.
  See [Coverage](../../../docs/rust-programming.md#coverage).
- **No `unwrap` or `panic!` outside `main` and tests.** Use `?` with `anyhow` (binaries) or `thiserror` (libraries);
  `expect("invariant: …")` only when a reader can verify the invariant in one line.
- **`unsafe_code = "forbid"`** in `[workspace.lints.rust]`; every member crate declares `[lints] workspace = true`.
- **One stack: Axum, Tokio, and [PostgreSQL](../postgres/SKILL.md).** Extend the existing router, entity, and
  runtime.
- **Target macOS and Linux only.** Add no `cfg(windows)` arm, `.exe` name, `%USERPROFILE%` fallback, or Windows CI or
  release job; `cfg(unix)` covers every host we ship.
- **Use `portal::hosting::shutdown_signal`** (SIGTERM + SIGINT); no inline `ctrl_c().await.unwrap()` in `main`.
- **Iterate on failure-only output.** When installed, run agent-facing `cargo build`, `check`, `clippy`, `test`, and
  `nextest` through RTK; it keeps only failures, warnings, and exit codes. Use plain Cargo for `cargo fmt`, coverage,
  project gates, `--message-format` consumers, and raw diagnostics. Run the `features` harness with `rtk cargo test -p
  features`.
- **Comments and tests describe the present.** No "we used to…" or "legacy" narration. Delete old paths, flags, and
  aliases; git holds the past. Keep only the *why* behind a live invariant or migration.
- **A removal removes the whole seam.** In the same change, delete the types, catalog and manifest entries, fixtures,
  CSS, tests, and docs that existed only for the removed caller, plus any enum variant or constant left with no member.
  Find the callers first with `spannercg callers <symbol>` and `spannercg impact <symbol>` (see
  [`docs/code-graph.md`](../../../docs/code-graph.md)); then `git grep -n '<removed-name>'` must return no obsolete
  references in code, copy, or docs. Test the surviving behavior.
- **Refactor by the [refactoring steps](../../../docs/rust-programming.md#refactoring).** For one untargeted file pass,
  use [`random-refactor`](../random-refactor/SKILL.md).

Everything else, including where we differ from Google's Rust Style Guide, is in
[`docs/rust-programming.md`](../../../docs/rust-programming.md).
