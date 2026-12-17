---
title: "Project"
description: "A Project is what clients call a Matter."
---

A **[Matter](matter.md)** in client English. The durable container every [Notation](../notation.md#notation) lives in.
Has a `status` (`open`, `closed`, `archived`) and is **always opened against an [Entity](entity.md)** — a legal
organization, or a `Human` entity for a solo natural person. The `entity_id` FK is `NOT NULL`: a matter without an
entity is a bug.

An open Project reads `active` only under the [Official](official.md) onboarding execution rule. Before execution, a
Project whose code begins with `navigator` reads `open` and all other open Projects read [Pitch](pitch.md). The stored
`status` tracks whether the Project is open, closed, or archived.

A self-serve founder can open a personal Project, identified by `navigator-<person-id>`, on Neon Law. The founder is its
client-side participant. Each Nevada LLC has its own Notation and questionnaire answers in that Project. Starting
another formation is an explicit choice. Moving a draft into its own self-serve Project preserves the Notation ID,
answers, and original intake link. The owner files with Nevada and can request attorney help separately.

Opening a firm matter requires an attesting attorney on the lawyer tier (`owner`, `admin`, or `lawyer`) to serve as its
lawyer DRI. The shared opening command checks that tier before writing the Project or its participation rows. An Admin
opening a Project also needs Admin membership on its owning [Firm](firm.md).

Lifecycle status changes move through the shared transition command (`store::projects::transition_project_with_reason`):
the REST door is `POST /app/api/projects/{id}/lifecycle`, which the CLI's `project close` calls, and the `close_project`
MCP tool calls the command directly. The descriptive `PATCH /app/api/projects/{id}` never touches `status`; it rejects
the field outright rather than accepting and forwarding it, so `closed_at` — derived only inside the transition command
— cannot be bypassed by a partial update reaching it through a second door. Close and archive transitions may carry an
RFC 3339 `effective_at` between matter-open and now; the command derives `closed_at` from that value so an existing
retention start can be corrected. Without it, a new close starts at the server's current time and an existing stamp is
preserved. A first close requires one of four pitch reasons or three active-matter reasons, matching the pre-close
onboarding classification. An active-matter close requires a completed e-signature envelope tied to the Project’s
onboarding notation. A pitch requires an offboarding document on file. For a pitch closed as declined, lapsed, or
withdrawn, the REST lifecycle endpoint used by CLI close files an internal letter before transition. Retries reuse that
letter. Other pitch reasons and the `close_project` MCP tool require an offboarding document on file.

With PostgreSQL lifecycle authority, `navigator project reopen <code> --reason new_matter_event` accepts an optional
`--effective-at` and appends a [Project Status Transition](project-status-transition.md). It clears the current close
date and reason, preserves previous entries and filed repository archives, and leaves unarchiving to the operator.
`navigator project status` shows the transition history.

A participating lawyer can permanently remove a Project closed for a pitch reason. To preview, run the command below.

```bash
navigator project delete example-pitch --dry-run
```

To delete it, drop `--dry-run` and type the Project code in an interactive terminal. Deletion removes the portal mount
and Deadlines, retires Tasks from the live workspace, and keeps the immutable Task Events. A linked calendar must finish
[Project Calendar Retirement](project-calendar-retirement.md) first. If Navigator generated an offboarding letter, a
Firm administrator must preserve it in a [Project Recovery Archive](project-recovery-archive.md) before deletion. Legal
Holds and references from retained records block deletion. The command works without a source repository and leaves
object-storage archives in place.

**`source_state`** is a *derived* read-only signal on the lifecycle projection (`GET /app/api/projects/lifecycle`),
never a stored column — [`store::project_surfaces::source_state`](../../store/src/project_surfaces.rs) computes it
purely from `repository_url`, `forge_provisioned_at`, and `git_initialized_at`. `not_enabled` (no repository requested),
`unknown` (a repository URL is recorded but this deployment's own provisioning pass never stamped it — a direct edit or
a pre-stamp row), `attached` (provisioned, no validated source committed or imported yet), and `initialized`
(provisioned and carrying validated source) are the states a row can reach today; `pending` and `failed` are reserved
for an asynchronous provisioning path nothing in this codebase writes yet.

**Every Notation belongs to exactly one Project.** The schema enforces this with a `NOT NULL` `project_id` FK on
`notations`. A Notation without a Project is a bug.

Opening a lawyer-led Project through the matter command creates an empty matter. The lawyer creates the engagement
afterwards, on the Project, like any other Notation — through `web`, the CLI, or Navigator MCP. Every door works this
way: none auto-creates a retainer alongside the matter, and Navigator MCP's `create_notation` names the Project it acts
on rather than opening one of its own.

Each Project has **one** deployment-scoped source repository, named for its `code`, holding that Project's notation
templates under `templates/`, client [Portal](portal.md) under `apps/portal/`, and source-side document pointers
([Pointers](pointer.md)) under `blobs/`. The root `documents/` directory is Git-ignored and only holds the
[Blobs](blob.md) those pointers name, staged for or pulled down by `navigator project sync`; neither folder is portal
content or a document store. Legal files, client material, answers, and produced documents remain in the deployment's
private documents bucket (prefix `projects/<code>/documents`) and Navigator [Assets](asset.md). Google Drive stays as a
per-Project ingest dropbox — Workspace users drop files in; Navigator copies them into the documents bucket and never
treats the folder as a live store. [`project-repositories`](../project-repositories.md) is the canonical deployment map
and source boundary. On the installation's Forgejo the repository is `<firm-slug>/<project-code>`: the owning
[Firm](firm.md)'s organization, named by its immutable `firm.slug`, holds it under the Project's `code`
(`store::firms::forgejo::repository_path`).

`project.code` is **lowercase letters, digits, and single hyphens**, alphanumeric at both ends, at most 80 characters —
enforced by [`store::projects::is_valid_code`](../../store/src/projects.rs) and the PostgreSQL constraints on
`project.code`. No uppercase, no underscores, no other punctuation, and no spaces.

The Project description is a short, client-safe scope summary of about 200 words. Edit it in the web app or with
`navigator project set <code> --description "…"`. Read it on the lawyer Overview or with `navigator project status
<code>`. The [Nightly Project Update](nightly-project-update.md) copies an excerpt to the internal Slack channel
description and puts the full text in the channel canvas.

Use `navigator project list` to scan the Projects visible to the signed-in session. The list shows the lifecycle,
opening date, one-line summary, and whether the configured workspace holds a checkout. Use `--query` to filter by code
or summary, `--status` to filter by lifecycle, and `--json` for structured output.

The Project calendar uses an explicit IANA time zone when the lawyer sets one with `navigator project set --timezone`.
Otherwise it uses the governing jurisdiction when that jurisdiction has a single identified zone, then the zone shared
by the current case venues. The fallback is Eastern Time (`America/New_York`), including daylight saving time. Changing
the default leaves saved Deadline dates and hearing instants in place.

**The code is the matter's URL.** Its show page is `/app/projects/{code}` and its Portal is
`/app/projects/{code}/portal/`; the internal UUID appears in neither. That holds because both directions read the `code`
column and neither consults the id — `portal::dioxus_app::project_show_path` writes a code into every link Navigator
renders, and `project_id_from_path` reads one back. A lowercase UUID is itself a well-formed code, so nothing could
refuse one on sight; what keeps ids out of URLs is the lookup, not the shape of the segment.

The code is **required at matter-open** and is **stored exactly as the caller supplies it** (normalized for case and
whitespace by `store::projects::normalize_code`, then checked against `is_valid_code`'s shape and reserved-word rules).
`store::projects::open_matter` never generates or appends anything to it: the code is a coordinate the caller already
committed to elsewhere — the `project:` value in a repository's `navigator.yaml`, the matter's Drive folder name, the
Notion `Project code` URL — so Navigator inventing a different one would strand those bindings the moment `project.code`
is written. A collision with an already-open matter's code is refused as `OpenMatterError::CodeConflict` (surfaced as an
HTTP 409 or an MCP `conflict`), not silently resolved; the caller picks a different code and retries.
`store::projects::code_from_name` still exists — it derives a default stem (name plus a short generated suffix) for the
one caller that has no operator-supplied code to begin with, the self-serve retainer walk (`portal::retainer_walk`).
Uppercase and underscores stay out deliberately: the code is also the repository name (see
[`project-repositories`](../project-repositories.md)).

**The code is unique within its Firm.** `project_code_available` is the check matter-open and rename both run, and
`UNIQUE (code)` keeps the same spelling off every other Firm as well, because `/app/projects/{code}` addresses one
Project. A collision is `OpenMatterError::CodeConflict` or `RenameCodeError::CodeTaken`.

**Rename goes through one command.** `navigator project rename` and `POST /app/api/projects/{id}/code` change the code
for an Owner, or an Admin who oversees the owning Firm. The same transaction records a [Project Code
Rename](project-code-rename.md): the DevOps follow-up for the Forgejo repository (`<firm-slug>/<code>`), the Project
Folder names, the documents prefix (`projects/<code>/documents`), the finance prefix (`finance/<code>`), and
`repository_url` when its last segment is the old code. `hudson ops forgejo apply-project-code-rename` renames the
Forgejo repository and writes that URL. Folder names and object prefixes stay on the job until the operator marks each
one complete. A direct `UPDATE` of `code`, and `UpdateProjectCommand`, still cannot change it. A second rename waits
until the open follow-up is finished.

**`brand` records the [Brand](brand.md) assigned to this Project.** It is a key validated against the live Brand
catalog. At matter-open the server uses the request brand by default; an Owner or authorized Firm Admin may select a
Firm/brand pair at creation or change the pair through `UpdateProjectCommand` or `navigator project set --firm <name>
--brand <key>`. `store` does not depend on `views`, so `Project::brand` is a plain validated `String`; the PostgreSQL
schema defines the persisted constraints.

**`firm_id` records which [Firm](firm.md) owns the Project.** The Firm must wear the same `brand`, as recorded by the
[Firm Brand term](firm-brand.md). `store::projects::open_matter` and the self-serve retainer walk resolve this pair at
matter-open and refuse a brand no Firm wears. `store::schema::apply` assigns each unowned Project to the Firm wearing
its brand, then uses the anchor Firm only when no Firm wears that brand. It never creates a Firm and preserves existing
assignments. Owners can target any Firm; an Admin must administer the target Firm. The CLI accepts a Firm name, resolves
it through the caller's authorized Firm directory, and sends the Firm/brand pair together. The repository manifest
records this pair as `project.firm` (UUID) and `project.brand` (key).

Object-storage artifacts (rendered PDFs, signed documents, generated exports) live in
`gs://YOUR_PROJECT_ID-assets/projects/{id}/` for machine reads, and the nightly store→Parquet snapshots are immutable
objects in GCS — so deleting a Project's database rows never deletes its archives.

Working files live under the documents-bucket prefix `projects/{code}/documents` — a key convention in the deployment's
private documents bucket, not a bucket per Project. Google Drive is an ingest source. The firm working root holds the
canonical [Matter Folder](matter-folder.md) tree. A separate [Client Submissions](client-submissions.md) root admits
client Writers without granting access to working material. [Project Folders](project-folder.md) retain provider IDs and
typed slots. Navigator checks provider access and copies admitted files into the documents bucket. Later document reads
use object storage, and CI never publishes documents into Drive. Project participation grants Navigator and deployed
application access, never source-forge access. `store::project_surfaces` creates or adopts the handles. Their retry
API/CLI are `POST /app/api/project-surfaces/{id}` and `navigator project setup <code>`. The [Nightly Project
Update](nightly-project-update.md) defines the planned nightly parent DAG and its membership, Slack, repository, and
calendar children. Both parent runtimes converge open Projects' folder trees before Slack admission; the implemented
children perform membership, Slack, and repository work.

**`onboarding_jurisdiction` is the state whose law and arbitration seat an onboarding letter names.** A
[Clause](clause.md) input normally binds a questionnaire state, which forced every onboarding template to ask its own
single-choice "which jurisdiction governs" question to restate a fact the matter already knows. A Clause input typed
`jurisdiction` may instead bind `project.onboarding_jurisdiction` directly (`rules::clauses`); the render reads the live
value at fill time. A new Project takes the owning Firm legal Entity's jurisdiction when available. Set a different
jurisdiction when opening with `navigator project create --onboarding-jurisdiction <state>`, or change the recorded
choice with `navigator project set --jurisdiction <state>`. Project status and the lawyer's matter details show the
onboarding jurisdiction. The matter's `jurisdiction_id` governs the matter itself and derives the pooled IOLTA account.

- Schema and commands: [`store::projects`](../../store/src/projects.rs) ·
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)

The table is `project`.

Schema: [`project`](../../store/postgres/schema.sql).
