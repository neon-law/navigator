# Neon Law Navigator

Navigator is a general-purpose agentic lawyering engine. This public Rust repository contains reusable code, notation
templates, tests, website copy, documentation, and Agent Skills. Keep client data and legal work product in
Navigator-managed systems and approved stores. Follow [public contributor safety](docs/public-contributor-safety.md).

## Attorney control of scheduling

Lawyers can directly edit the Deadlines and Tasks they are authorized to manage. The calendar mirror carries each edit
and keeps later edits from a lawyer on a managed event. The history records each change. Firm and Project access, record
integrity, and review of proposed court dates apply.

Render calendar descriptions in readable English using the lawyer's notes and the facts about the record.

## Repository boundary

- Private marketing strategy and business plans belong in Notion; use
  [notion-marketing-plans](.agents/skills/notion-marketing-plans/SKILL.md).
- Engineering issues and implementation plans belong in Linear. Approved public copy belongs in locale catalogs.
- Matter notes and transcripts belong on the Project's own private or shared Notion page. See
  [what Notion holds](docs/third-party-integrations.md#what-notion-holds).
- Keep private plans, firm records, operational details, and client content out of Git, PRs, comments, and captures.

Use Cargo, isolated worktrees, focused TDD, and shared code. Follow the [Agent Skills](.agents/skills) and name domain
tables from the glossary. The load-bearing members of the 34-crate workspace: `store` owns PostgreSQL-backed accessors
and the graph; `model` holds the domain types, validators, and parsers that open no connection, which `store` and
`cloud` re-export and the lean `navigator` links instead of them; `portal` is the mountable Axum application
(authenticated API, inbound email, Dioxus server-side rendering); `webapp` is the Dioxus client bundle; `neon` is the
brand binary that publishes the public face; `server` runs the integration tests against the mounted app; `cli` is the
lean `navigator` binary (Projects, Jujutsu repositories, `validate`) and the library that holds their rules; `deploy`
builds `hudson`, the operator CLI (`dev`, `ops`, Firm configuration); `scorpio` is the Ephemeris CLI; `views`,
`workflows`, `workflows-service`, `billing`, `cloud`, and `archives` round out the surfaces the docs name. `Cargo.toml`
is the authoritative member list.

Target macOS for development and the CLI, and Linux/amd64 for deployed services. Add no Windows paths, jobs, or release
archives.

## Confidentiality before publication

On a lawyer machine, use [the confidentiality check](docs/public-contributor-safety.md#check-before-sharing) before
committing code or other files, pushing a branch, or creating or editing a Linear issue, PR, comment, or attachment. Use
the authenticated local Pre-Filing PII Check where specified, and review forms it cannot inspect. Stop on findings or
incomplete coverage. A [Software Factory](docs/glossary/software-factory.md) — Cursor, Obvious, or Devin — is exempt
from the check while it receives no client data.

## Current contracts

Treat applicable [Covenants](docs/glossary/covenant.md) as constraints on every change. Preserve stronger compatible
protections and take conflicts between duties to a lawyer.

Describe the system in the present tense. Git holds decision history and superseded behavior. State the reason for a
current constraint once, at its source.

Test observable behavior and meaningful boundaries. Remove tests that only preserve retired copy, mirror constants or
fixtures, or duplicate another check. Keep coverage for authorization, isolation, durability, and active migrations.

## navigator or hudson

Every authorized application operation belongs in `navigator`, the toolchain Project repositories name and Homebrew
installs. This includes People, Firm and Brand administration, Legal Plans, mail drafts, Inbox, Downloads, and local
Notation previews and rendering. Lawyers can create contacts without a Project requirement. Firm-role grants follow Firm
administration; only an Owner creates Admin or Owner identities. Creation does not itself grant Project participation.

`hudson` operates the installation through `ops` and `dev`: cloud access, deployments, infrastructure, migrations,
backups, recovery, and secrets provisioning. Application commands use Navigator's existing authenticated site session
and key storage. Keep compatibility spellings during the release transition; do not add application commands to Hudson.

## Find the term first

Before naming a table, field, state, or UI concept, search the glossary. Run `navigator glossary list` for term titles
and plain-language descriptions. Then run `navigator glossary show "<Term>"` for a term's full definition. Use the
glossary's term when one fits; when none fits, add a glossary entry in `docs/glossary/` in the same change rather than
inventing a synonym.

## Navigate code with the graph

Ask the shared [code graph](docs/code-graph.md) before grepping or reading whole files. `spannercg_explore` (MCP) or
`spannercg explore <words>` returns the relevant symbols, source, callers, and dependents in one call; `callers`,
`impact`, and `affected` answer who calls a symbol and what a change breaks. Pass it the symbol names from a glossary
entry's `Code:` line. Grep for text the graph does not index: copy, Markdown, YAML, and SQL. The graph lags `main` by up
to a day, so confirm a line number in the file before editing it.

## The omnichannel inbox and the Person CRM

The inbox is a three-layer slice of the workspace: `store/src/inbox.rs` owns the PostgreSQL conversation, message,
ingress, and assignment accessors; `portal` owns the seams — `inbound_email.rs` receives SendGrid Inbound Parse,
archives the raw message, and hands it to the store, while `lawyer_mailbox.rs` keeps a lawyer's own outgoing address
from re-entering the queue as a counterparty; `webapp/src/inbox.rs` renders the Dioxus list, thread, and triage
surfaces. Inbound email resolves its sender to a Person (alias-aware, primary plus `person_mailbox`) at ingest and
persists that association on the conversation; unknown senders may create a Person row. Automation writes identity and
Relationship Log entries only — never a typed `relationship` or `entity_role` edge, and never a `person_mailbox` alias
row. Conflicts read the one firm-wide graph through `store/src/conflicts.rs`; email-derived identity lands there by
being a correct Person, not by minting edges.

## Email and signature requests

Keep email correspondence, including Gmail, draft-only. The lawyer reviews and sends it.

A Gmail link pasted from the browser (`https://mail.google.com/…/#inbox/FMfcgz…`) goes to `navigator mail read`,
`parse`, or `save` as it is. The Gmail connector takes only API ids: run `navigator mail id '<link>'` first and pass it
the id that prints.

- Prepare a DocuSign signature request with `navigator notation envelope prepare <notation-id>`.
- Use the sender view to review the signing fields with the lawyer.
- Send only after the lawyer explicitly approves the document, recipients, and signing fields. Run
  `navigator notation envelope send <notation-id>`.
- Verify the envelope ID and status with `navigator notation envelope status <notation-id>`.
- To have DocuSign email the client an engagement letter, start with `navigator project onboard --delivery emailed`.

## Least code, coverage never lower

Write the least amount of code the behavior needs: delete dead code instead of annotating it, consolidate duplicated
helpers into the sanctioned seams, and name a test before the change that satisfies it. CI requires 100% line coverage
on the required source scope and reports expanded workspace coverage. Re-verify coverage when subtracting tests. See
[`docs/agent-workflows.md`](docs/agent-workflows.md).

## Build within the baseline

Every Rust build fits one baseline machine: `blacksmith-8vcpu-ubuntu-2404`, 8 vCPU and 32 GB. CI/CD, the coding
factories, and the macOS devices that build Navigator features size their memory and CPU to it. When a crate outgrows
it, measure the peak and reduce it; a larger runner raises the cost of every release, so propose one only with its cost.

## Helpful commands

### Reading the ontology

```bash
cargo run -p cli -- glossary list
cargo run -p cli -- glossary show "Lawyer Review"
```

### Reading the Project Skill catalog

A Project Skill is a jurisdiction/practice-area playbook a Project pins onto its own `navigator.yaml` — distinct from
the Agent Skills under `.agents/skills` this file just pointed you at. See
[`docs/project-skills.md`](docs/project-skills.md) and `glossary show "Project Skill"`.

```bash
cargo run -p cli -- project skill list
cargo run -p cli -- project skill show nv estates
```

### Starting web

```bash
cargo run -p hudson -- dev up --path "$PWD"
set -a; source .devx/env; set +a
cargo run -p neon
```

### Lifecycle commands

```bash
cargo run -p hudson -- dev down --path "$PWD"
```

### e2e Testing

Run if doing UI changes.

```bash
cargo run -p hudson -- dev browser-e2e
```

### Testing

Run the focused test while writing the change. Before pushing a pull request, run `navigator validate`, or the CLI crate
when `navigator` is not on `PATH`. Do not re-run the workspace suite at that step. CI runs it.

```bash
navigator validate
cargo run -p cli --quiet -- validate
```

### Local K8 Development

If we spin up local Kind, inspect workloads with:

```bash
kubectl --namespace navigator get pods
kubectl --namespace navigator describe pod <name>
kubectl logs --namespace navigator <name> --all-containers --tail=100
```

## The sample matters

The fixture seeds four matters, each with its own client, its own practice, its own Brand, and its own declared Matter
Pages:

| Code | Matter | Brand | Repository |
| --- | --- | --- | --- |
| `sample-litigation` | *Cruller v. Prine* | Neon Law | `neon-law/sample-litigation` |
| `sample-transactional` | *Widget Works — Outside Counsel* | Guieb & Shook | `neon-law/sample-transactional` |
| `sample-estate` | *Estate of Bigfoot* | Vesta Estate Planning | `neon-law/sample-estate` |
| `sample-divorce` | *Tansy v. Tansy* | Daybridge Divorce | `neon-law/sample-divorce` |

On staging the Neon Law Firm owns the `neon` Brand and every matter that wears it. Each GitHub repository is a public,
read-only snapshot that local development seeds from, named for the Project code it mounts on. Staging's source of truth
is its Forgejo installation, under the owning Firm's current `<firm-slug>/<code>`.

## Use CLIs and MCPs over Computer Use

- `navigator` — our own app or the CLI target
- `gh` — GitHub CLI for PRs

## Devin specific instructions

Devin boots from [`.devin/blueprint.yaml`](.devin/blueprint.yaml), whose `initialize` runs the same
[`.cursor/install.sh`](.cursor/install.sh) as Cursor and sources its `/etc/profile.d/navigator-*.sh` in every shell. The
Cursor notes below apply as written. Install leaves an already-running Docker daemon's storage driver alone and builds
the pinned Dioxus CLI from source when the prebuilt binary needs a newer glibc than the image ships.

Start the PostgreSQL fixture, the worktree runtime, the hydration bundle, and host `web`:

```bash
bash .cursor/start.sh
hudson dev worktree-env up --path "$PWD"
set -a; source .devx/env; set +a
hudson dev build-webapp
cargo run -p neon
```

From a second shell, run the browser gate against that server. A harness skip is not a pass.

```bash
set -a; source .devx/env; set +a
export NAVIGATOR_TEST_POSTGRES_PORT=25432
hudson dev browser-e2e
```

Sign in for authenticated pages through [`open-admin-server`](.agents/skills/open-admin-server/SKILL.md) and
`navigator site login`. Run `hudson dev worktree-env down --path "$PWD"` before handing off. The executable
specification for this setup runs with `cargo test -p features --test cloud_agent_environment`.

## Cursor Cloud specific instructions

A Cursor Cloud Agent boots from [`.cursor/environment.json`](.cursor/environment.json), whose `install` runs
[`.cursor/install.sh`](.cursor/install.sh).

```bash
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=lld -C strip=symbols"
navigator validate
```

When `navigator` is not on `PATH`, run the same check through the CLI crate: `cargo run -p cli --quiet -- validate`.

PostgreSQL is the application storage authority. Boot runs the disposable fixture on `127.0.0.1:25432` and login shells
export `NAVIGATOR_TEST_POSTGRES_PORT`. Use [`postgres`](.agents/skills/postgres/SKILL.md) and the [disposable test
fixture](docs/test-database.md). A non-login shell exports the port before a PostgreSQL-backed test:

```bash
export NAVIGATOR_TEST_POSTGRES_PORT=25432
```

Install also puts KIND, Helm, the `wasm32-unknown-unknown` target, the pinned Dioxus CLI, `navigator`, and `hudson` on
`PATH`. It caches the pinned Chrome for Testing browser and chromedriver under `~/.cache/navigator/chrome-for-testing`.
Boot does not create a cluster. Login shells export `NAVIGATOR_KIND_NO_HOSTPORT=1` so nested Docker can program KIND
`ClusterIP` through nftables kube-proxy. A non-login shell exports the flag before a KIND command:

```bash
export NAVIGATOR_KIND_NO_HOSTPORT=1
```

For a local KIND tier or browser E2E, start the worktree runtime, source its environment, and run host `web` as in
[`kind-local-dev`](.agents/skills/kind-local-dev/SKILL.md):

```bash
hudson dev worktree-env up --path "$PWD"
set -a; source .devx/env; set +a
cargo run -p neon
```

Then run the browser gate against that live server. `dev browser-e2e` starts the cached Chrome for Testing pair and sets
`NAV_REQUIRE_HARNESS=1`. A harness skip is not a pass.

```bash
hudson dev browser-e2e
```

Authenticated pages and `navigator project feedback-check --all-projects` need a Navigator session. After the worktree
`web` is up, follow [`open-admin-server`](.agents/skills/open-admin-server/SKILL.md): grant Lawyer, sign in through the
local Rauthy fixture, then `navigator site login --host http://localhost:<port>` with the worktree web port from
`.devx/env`. Use `localhost`, not `127.0.0.1`: the site redirects the numeric loopback host, and the CLI does not follow
that redirect.
