---
name: random-refactor
description: >-
  Review one tracked Rust file, chosen at random or named by the user, against workspace conventions, the standard
  library, the glossary, and its siblings, then simplify it and replace behavior comments with end-to-end Rust Cucumber
  tests. Use for an untargeted quality pass.
---

# `/random-refactor`: one file, three comparisons, then the smallest honest edit

Read [`docs/public-contributor-safety.md`](../../../docs/public-contributor-safety.md),
[`docs/rust-programming.md`](../../../docs/rust-programming.md),
[`docs/glossary/README.md`](../../../docs/glossary/README.md), and [`rust`](../rust/SKILL.md) first; the edit follows
its [refactoring steps](../../../docs/rust-programming.md#refactoring). Code is the source of truth; git holds the past.
Simplify the Rust codebase and write Rust only so builds and CI rely on Rust caching alone (`sccache` and Cargo in
`.github/workflows/rust-compiler-cache.yml`). One pass over one file: not a sweep, and not a substitute for
[`implement-issue`](../implement-issue/SKILL.md), [`review`](../review/SKILL.md), or
[`author-docs`](../author-docs/SKILL.md). Keep this file short.

## 1. Choose the file

If the user named a tracked `.rs` path, use it. Otherwise pick one tracked, hand-written, non-test Rust file; the
snippet runs under macOS bash 3.2 and zsh alike. Draw again when `/tmp/navigator-random-refactor/<file-stem>-*.md`
already exists: step 5's reports are the ledger.

```bash
git ls-files '*.rs' | grep -v -e '/tests/' -e '_tests\.rs$' -e 'build\.rs$' | sort -R | head -n 1
```

Record the path, the crate, and `rtk git log -1 --oneline -- <path>`. Refuse `target/`, bindgen blobs, and `OUT_DIR`.

## 2. Read the references that apply

`spannercg explore <file-stem>` and `spannercg callers <symbol>` ([`docs/code-graph.md`](../../../docs/code-graph.md))
show who depends on the file. Check domain terms with `navigator glossary list` and `navigator glossary show "<Term>"`.
rustc, clippy, and rustfmt review first (`M-STATIC-VERIFICATION`); lint overrides use `#[expect]`
(`M-LINT-OVERRIDE-EXPECT`). Run `cargo fmt --check` and `rtk cargo clippy -p <crate> --all-targets -- -D warnings`. Grep
`library/std` and `library/core` under `$(rustc --print sysroot)/lib/rustlib/src/rust/library`
(`rustup component add rust-src`) before a local helper; never invent a std API. Read only the Book and Rust by Example
chapters the file uses (Foundation learn catalog; Klabnik/Nichols/Krycho), and Writing Automated Tests and Test
Organization when tests are the finding.

Cite the [API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html) (C-CONV, C-GETTER, C-CTOR,
C-GOOD-ERR), the [Clippy lint index](https://rust-lang.github.io/rust-clippy/master/), or Microsoft's [Pragmatic Rust
Guidelines](https://microsoft.github.io/rust-guidelines/) (`M-UPSTREAM-GUIDELINES`, `M-REGULAR-FN`, `M-AVOID-WRAPPERS`,
`M-LOG-STRUCTURED`, `M-STRONG-TYPES-GUARD`) only for the finding they name. A public item with no caller is unused.

## 3. Compare similar patterns

Identify the file's public types, error enum, traits, Axum extractors, store module, DBOS workflow, or CLI subcommand.
Search the workspace for the same names, the `thiserror`/`anyhow` split, extractor order, and Cucumber coverage in
`features/tests/features/`. Cite at least two siblings as `path:line`. A copy of a helper two crates over is a finding;
two rules that only look alike are not.

## 4. Answer every review question with evidence

Each answer needs `path:line`. "Seems fine" is not an answer.

- **Is this actually needed?** Delete the unused path, non-Rust detour, and its seam rather than documenting why it
  remains. Simplify the Rust code so every line earns its keep.
- **Does it describe only the present?** (`M-NO-META-DESIGN-DOCUMENTATION`). Remove chronology and comments that narrate
  behavior; replace behavior comments with executable Rust Cucumber scenarios in `features/tests/features/`. Keep only
  the live invariant *why*.
- **Is it said once?** Name the owner of each rule, constant, and helper here. A second copy is a finding.
- **Is it tested?** Name the covering end-to-end Rust Cucumber scenario (`features/`), or rustc coverage's missed lines.
  Rust Cucumber is the only way to describe observable behavior in plain English (`Given`/`When`/`Then`), using the
  tight vocabulary of [`docs/glossary/`](../../../docs/glossary/README.md) with no invented synonyms (add a glossary
  entry when none fits). Prefer end-to-end Cucumber scenarios driving real boundaries (`M-INTEGRATION-TESTS`,
  `M-DESIGN-FOR-AI`, `M-TAUTOLOGICAL-TESTS`); keep unit tests (Book ch.11) only where needed to cover internal branches
  for 100% coverage. For multi-step or side-effecting flows, follow the steps through a DBOS workflow
  ([`docs/dbos-durability.md`](../../../docs/dbos-durability.md), [`durable-execution`](../durable-execution/SKILL.md))
  with deterministic Effect Keys so execution stays durable and steady.
- **Is it documented?** The `//!` header [says where it fits](../../../docs/rust-programming.md#say-where-a-file-fits).
  Do not doc a private helper whose name is the contract, and move behavioral prose out of comments into Cucumber.
- **If applicable, is it featured in our Presentations or Workshops?** Search `server/content/workshops/navigator/`
  (`RUST_IN_PEACE.md` is the presentations catalog). A cited code slide is the source: update it with the file. Leave
  spoken workshop words alone; see [`authoring-slides`](../authoring-slides/SKILL.md).

Check the panic, `unsafe`, extractor, and logging (`M-LOG-STRUCTURED`) rules in `docs/rust-programming.md`.

## 5. Write the report, then take one action

Write one report at `/tmp/navigator-random-refactor/<file-stem>-<shortsha>.md`, including a zero-finding result. Keep
citations. Do not copy client data, legal files, real contact details, production identifiers, or Linear titles into the
report or any `.feature` file. Then take exactly one action and keep the covering test green.

- **Zero findings, or an author or council decision:** stop. Hand the report back.
- **Clear, small, evidence-backed findings:** one finding, one seam. Prefer replacing behavior comments with a
  glossary-strict `Given`/`When`/`Then` Rust Cucumber scenario in `features/tests/features/`, simplifying Rust code, or
  routing a multi-step flow through DBOS. The seam may span the files a removal or covering test needs (a removal
  removes the whole seam, per `rust`), never a second finding. Covering test first, present tense. Run `cargo fmt`, the
  focused test (`rtk cargo test -p features --test <journey>` confirming `N steps (N passed)` with no failed or skipped
  steps), `rtk cargo clippy -p <crate> --all-targets -- -D warnings`, and `navigator validate`.
- **Hold the coverage floor at 100%** ([rustc
  instrument-coverage](https://doc.rust-lang.org/rustc/instrument-coverage.html)). Never lower `required_line_coverage`
  or add an exclusion; re-verify coverage when a test goes. Covering a file listed in
  `.github/coverage-baseline-exclusions.txt` and removing its entry is one good finding.
- **Teaching-surface drift only:** fix the doc, comment, or test. Do not rewrite workshop spoken words.

Open the change through [`create-pr`](../create-pr/SKILL.md): the report, minus anything private, is the PR body.
