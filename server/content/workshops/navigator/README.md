---
kind: workshop
title: Using Neon Law Navigator
description: Work one litigation matter end to end, from the retainer template to its Matter Pages.
---

# Using Neon Law Navigator

This workshop uses one local matter from start to finish: **Cruller v. Prine**. The matter code is `sample-litigation`,
local development seeds it from the public [litigation sample snapshot](https://github.com/neon-law/sample-litigation),
and its data is synthetic. On a staging deployment the same Project's repository lives on that deployment's Forgejo, and
Forgejo is where every review, gate, merge and `cd` run in this workshop happens. The GitHub snapshot is a seed for
local development only. Every attendee sees the same matter through the role assigned to their local account.

The fixture seeds two more matters beside it — `sample-transactional` and `sample-estate` — so the participation-scoped
project list has something in it. The exercises stay on one matter on purpose; the other two are there to be seen from
`/app/projects`, not worked.

## Why do this

Today, a matter often lives across a practice-management suite, email, a document store, and a signature tool. The
client sees none of that coordination and calls for an update. The firm pays per seat for the glue between systems.

Navigator changes the work in four ways:

- **Same-day engagement**: a services page leads to a questionnaire, a drafted document, lawyer review, and a send in
  one system.
- **A bill the firm owns**: the firm runs the software with a repository per matter, rather than a per-seat licence.
- **Security by assignment**: participation gates every door, refusals are logged, and a lawyer approves before
  anything leaves.
- **A client surface per matter**: the matter's repository declares its Matter Pages.

You leave with a litigation matter walkthrough and a three-minute demo you can run at your firm. You can also identify
which outcome your firm would buy first and what it would need to see.

The client sees the Matter Pages declared by the Project repository and allowed by their participation.

### Learning objectives

- **Remember** — identify Project, Template, Notation, Workflow, and the unique onboarding / offboarding pair.
- **Understand** — connect each noun to the database row that makes the workflow durable and inspectable.
- **Apply** — open the litigation matter, bind the shared retainer template, and view its Matter Pages.
- **Analyze** — inspect the notation state and the matter's participation-scoped views.
- **Evaluate**: identify which outcome your firm would buy first and what it would need to see.
- **Create** — make a small, testable change in the sample project and refresh the local matter.

---

Start by naming the four nouns. The workshop keeps every exercise on one matter so the room shares one durable
reference.

### The running matter

The local development fixture seeds three open Projects. This is the one the workshop works:

- **Name** — Cruller v. Prine
- **Code** — `sample-litigation`
- **Matter** — trespass to land, and rescission of the doughnut instrument
- **Seed snapshot** —
  [neon-law/sample-litigation](https://github.com/neon-law/sample-litigation)
- **Repository on staging** — `<firm-slug>/sample-litigation` on the deployment's Forgejo
- **Firm matter page** — `/app/projects/sample-litigation`
- **Client matter page** — `/portal/projects/sample-litigation`

The other two seeded matters are `sample-transactional` (a company on a monthly retainer) and `sample-estate` (an estate
plan). Each carries its own repository and its own declared Matter Pages, shown the same way.

The Project code identifies the matter in both URLs. Open `/app/projects/<code>` in the Firm workspace. Share
`/portal/projects/<code>` on the matter’s Brand host with a client who participates in that Project.

---

Point out the code in the matter URL. It is the stable, human-readable project identity used throughout the exercise.

## Develop locally

### Start the local room

The same local `web` process resolves its public face from the host. Staging serves Neon Law at `www.neonlaw.com`;
production serves each other Brand at its own `www` host, such as `www.deleteyourdata.com` for DeleteYourData.com and
`www.guiebshook.com` for Guieb & Shook. The route and application stay shared; the host selects the brand's copy, mark,
font, and colour layer.

The Navigator CLI owns the complete local lifecycle. From a New Worktree, run:

```bash
cargo run -p hudson -- dev worktree-env up --path "$PWD"
set -a; source .devx/env; set +a
cargo run -p neon
```

The boot command provisions the KIND dependency tier, applies the schema, seeds the sample matters, clones each sample
project, stages its `navigator.yaml`, `drafts/`, and commit, and writes the generated environment. The host web process
reads that environment on startup, so each matter's declared pages render on its show page after each boot.

The explicit refresh command uses the same clone and staging path when a sample project changes. Naming one matter
refreshes only that matter, which is the fast loop while iterating on a single repository:

```bash
cargo run -p hudson -- dev sample-project --project sample-litigation
```

Restart `web` after refreshing so it reads the new staged source. The generated `.devx/env` contains
`NAVIGATOR_SAMPLE_PROJECTS_DIR`, the directory every matter's source is staged under; source it before starting the host
process.

---

Run the boot commands before proceeding. Confirm that `.devx/env` names the staged sample-projects directory.

### Sign in

The local Rauthy fixture supplies five role-named accounts, all using the password `password`:

| Account | Role | Matter access |
| --- | --- | --- |
| `owner@neonlaw.com` | owner | firm-side matter view |
| `admin@neonlaw.com` | admin | administration surface; participation can be granted there |
| `lawyer@neonlaw.com` | lawyer | firm-side matter view |
| `clerk@neonlaw.com` | clerk | supervised matter view |
| `client@neonlaw.com` | client | client matter view and Matter Pages |

Open `$NAV_BASE_URL/auth/login`. Owners, Admins, and Lawyers land on `/app/home`, Clerks land on `/app/team`, and
Clients land on `/portal/projects`. For the firm walkthrough, open the sample litigation Project at the following URL.

```text
$NAV_BASE_URL/app/projects/sample-litigation
```

To see the client view, sign in as the synthetic client and open `$NAV_BASE_URL/portal/projects/sample-litigation`. The
matter page is participation-scoped. Use the local Admin account to exercise participation controls at `/app/admin`. The
localhost exercise needs no Tailscale connection.

---

Have each attendee sign in with the role relevant to their work. Keep the browser on the litigation detail page.

## Work the litigation matter

### Use the workspace sidebar

The left sidebar moves between workspace views. The links depend on the signed-in role. **Projects** opens the matters
you can access, and the links inside a matter open views for that one Project.

| Link | What to open it for |
| --- | --- |
| Home | Start with the agenda, recent activity, and your matters. |
| Calendar | Check scheduled events and docket dates. Switch between month, week, and agenda. |
| Deadlines | Review docket dates and court-date proposals. Mark finished Deadlines complete. |
| Tasks | Find assignable work across your matters and filter by Project or assignee. |
| Projects | Open a Project and move to its matter-specific pages. |
| Inbox | Triage correspondence and open the conversations available to the Firm. |
| Contacts | Look up People and Entities. |
| Documents | Find filed documents across the matters you can access. |

---

Start on Home as the Lawyer. Open Deadlines and Tasks from the left sidebar, then open Cruller v. Prine from Projects.
On a narrow screen, use the **More** menu to find the other destinations.

### Find practice and Firm tools

| Link | What to open it for |
| --- | --- |
| Billing | Review time entries, billing proposals, and invoices. |
| Reports | Read reports on the Firm's work. |
| Notations | Browse template-backed work and its workflow. |
| Content | Manage Brand content as an authorized administrator. |
| Firm | Open the Firm directory as an Owner, then select a Firm for its settings and resources. |
| Admin | Manage the administration surfaces your role and Firm membership allow. |

The account menu holds **Profile** and **Sign out**. The links shown to an Owner, Admin, Lawyer, Clerk, and Client
reflect their roles. Opening a bookmarked matter still requires the appropriate access to that Project.

---

Compare the Lawyer's sidebar with the Client's. In the Lawyer view, open Billing and return to the matter from Projects.
Point out the separate links on the Project page.

### The Firm Library

Every matter of a Firm starts from that Firm's private `library` repository, beside its Project repositories:

| In the library | What it sets |
| --- | --- |
| `drafts/*.md` | The Drafts every new matter of the Firm can open on. |
| `library.yaml` | The `retainer` a new matter starts from. |
| Legal Plan files | Each plan's filing rules and negotiated rates. |

---

The library is private, like a Project repository. A Project's own `drafts/` still override it code by code. Plan rates
live only in the library and the Firm's database; the lawyer sees them on a plan matter's Finances tab, under Fee
structure. Clients, Project repositories, and public pages never carry them. A matter with no Legal Plan says so in the
same place.

### Navigate a single matter

**Overview** shows the Project's status and open work. Its Open tasks card shows the earliest due date among open dated
Tasks. The Project can also have custom Matter Pages.

| Matter links | What they hold |
| --- | --- |
| Onboarding, Participants, Contacts | Engagement status, Project participants, and contact details. |
| Deadlines, Matter calendar | The docket and court-date review, plus the calendar's scheduled events. |
| Tasks | The work to complete, with assignee, due date, and state. |
| Communications, Documents, Matter notes | The Project's correspondence, files, and notes. |
| Matter timeline, Court docket, Custom fields | Project history, court entries, and configured fields. |
| Finances, Time & expenses, Invoices & transactions | The matter's billing activity and balances. |

---

Open Tasks and Deadlines on Cruller v. Prine. Return to Overview and find the task count without leaving the matter.

### Decide whether to record a Task or a Deadline

| Record | Example | Where it appears |
| --- | --- | --- |
| Task | Review the exhibit index by Friday. | Project Tasks, Overview, and the workspace Tasks list. |
| All-day Deadline | File the response by Friday. | Project Deadlines and the Project Calendar. |
| Timed Deadline | Attend the hearing at 10 a.m. | Project Deadlines, Project Calendar, invited work calendars. |

A Task captures work to complete, with an optional due date and a state. A Deadline records a scheduled appearance or a
date that binds the matter. Calendar reserves Busy time for timed appearances with the Firm's buffer. Eligible lawyers,
clerks, admins, and owners receive the invitation on their individual work calendars. Only the confirmed Firm-side
Project roster receives automated invitations. Rescheduling updates the original event. All-day Deadline entries send no
invitations and leave time free.

---

Create a Task with a due date in the synthetic Project and find it on Tasks and Overview. Open Calendar and confirm the
Task has no calendar entry. Compare a filing date with a timed hearing and find which one carries Busy time.

### Shared Project Calendars

The matter has one private, shared Project Calendar. When you check a proposed time, use your own calendar and the
shared calendar for this matter.

Project members receive access to the shared calendar. Create each event once, with the Project code first in the title.
The Deadline mirror manages the Firm-side invitations for timed appearances. A lawyer reviews invitations to clients and
other external guests. Use Busy for an event that needs to block scheduling.

At 03:33 UTC each day, the DBOS Nightly Project Update syncs open Projects’ shared calendars and posts the daily update
in each Project’s internal Slack channel.

---

On a synthetic Project, create a Busy event on its shared calendar. Assign a Lawyer with a confirmed Firm Workspace
address. After membership sync, verify the Lawyer can see the calendar and the event blocks their Navigator
availability. Check that the event title starts with the Project code and its guest list is empty. An assigned Clerk
also needs a supervising Lawyer DRI.

### The four nouns in one workflow

1. **Project** — Cruller v. Prine, the matter that owns the work.
2. **Template** — a versioned Markdown blueprint such as `onboarding__letter`.
3. **Notation** — one client and one Template bound inside the Project.
4. **Workflow** — the states and transitions that move a Notation from intake through review and signature.

The shared retainer template is available in the canonical catalog. A lawyer can bind it through the Navigator MCP
catalog:

```text
create_notation(template_code="onboarding__letter", project_id=<sample-litigation project id>)
```

The notation begins in its seeded workflow state. The lawyer reviews the generated work, advances the workflow through
the configured transitions, and the resulting documents remain tied to that Project and its audit trail.

---

Trace one notation from its template through its workflow state. Relate each step back to the same Project.

### One onboarding, one offboarding

Every Project has **one** onboarding notation and **one** offboarding notation. Those two kinds are unique on the
matter: a second retainer is not a second engagement, and a demand letter is not a closing letter.

Onboarding is the letter that opens the matter. Offboarding is the firm-signed closing letter that ends the
representation. Those two shared catalog codes are `onboarding__letter` and `offboarding__letter`. Opening the Project
does not create either notation; a lawyer binds them like any other template. A pitch with no prior notation may start
with its offboarding letter so the lawyer can close it; other first notations must open the matter.

The CLI seeds both letters. This workshop still binds the retainer through Navigator MCP as one onboarding walk. Close
the matter with the offboarding letter. Do not bind two onboardings on one Project:

```bash
navigator site notation create onboarding__letter \
  --project sample-litigation \
  --client-email client@neonlaw.com
navigator site notation create offboarding__letter \
  --project sample-litigation \
  --client-email client@neonlaw.com
```

---

Name the pair on Cruller v. Prine. The onboarding letter is `onboarding__letter`. The closing letter is
`offboarding__letter`. The Projects-list badge reads presence — `onboarding on file` — not execution. A bespoke letter
still counts if it declares `kind: onboarding` or `kind: offboarding`.

### Walk the retainer intake one question at a time

Navigator MCP binds the retainer in one call, but a lawyer can also walk it by hand at
`/app/lawyer/notations/{notation_id}/step` — one question per screen, the same focus-set chrome the client's own
self-serve intake shares: a step list naming the whole chain, a progress bar, and the question's own control below it. A
closed choice — the engagement's governing law, or a yes/no — renders as cards to choose between, not a bare checkbox or
a compact radio list. Completed steps show as plain markers; there is no revisit route today.

The client-facing half of the same chain is `/portal/projects/{code}/intake/{notation_id}` — the client confirms or
corrects whatever the lawyer already entered, through the identical chrome.

---

Start a retainer walk from `/app/lawyer/retainers/new` and step through a few questions live. Point out that the step
list names every question up front, not just the current one, and that the governing-law question at the end offers its
three choices as cards.

### Revise a document and read its Answers

A document can go through several versions before it is signed. Navigator shows the newest one and ends the one it
replaces.

| What happens to the earlier version | How it ends |
| --- | --- |
| It was never sent for signature | Cancelled when the new version opens |
| It is out for signature | Voided when a lawyer voids its envelope |
| It was signed, or its workflow finished | It stands, beside the new version |

Two Notations are versions of one document when they share the matter, the Template code, and the respondent. A matter
has one onboarding letter, so any two onboarding letters are versions of each other.

The matter's **Answers** tab is one table. Its Notation column names the document each Answer belongs to, and Recorded
reads on the matter's clock, such as `3 Dec 26, 10 AM PT (1 PM ET)`.

---

Use a synthetic Draft. Open a Notation from it and answer two questions. Change a sentence in the Draft, publish it, and
open the Notation again. Read the Answers tab: the earlier version's rows are gone, and the new version offers the
earlier values for confirmation. Open the new version's run page and find the earlier one under Attempts, marked
cancelled. Ask the room why the code never voids an envelope by itself: voiding emails every recipient, so a lawyer
decides. A legal engineer reads the rule in the `notation_replacement` function in `store/postgres/schema.sql` and its
tests in `store/src/postgres/notation_tests.rs`.

### The other notations on a matter

After the engagement is on file, the matter accumulates the work itself. Those later notations are not unique. A
litigation matter may carry many letters and filings. An estate matter may carry a will, a trust, and directives. A
review matter may carry a memo.

The vocabulary is one closed enum, `Kind`, in `rules/src/kind.rs`. A template declares `kind:` in its frontmatter.
Generated PDFs and lawyer uploads reuse the same strings on the asset lane. The notation kinds you add after onboarding:

- `letter` — a letter the firm sends on the client's behalf (demand, notice, settlement)
- `filing` — a document filed with a government body
- `will`, `trust`, `directive` — estate instruments
- `agreement` — a private agreement with a third party
- `pleading` — court paper filed with a court (complaint, motion, brief)
- `memo` — an analytical work product, not an executed instrument

Filed uploads that are not templates use `transcript`, `inbound_contract`, `certificate_of_naturalization`, or
`unclassified`. Content pages (`post`, `workshop`, `event`) and matter dashboards are not notations on the Project.

---

Walk the list against this litigation matter. The retainer is onboarding. A later demand letter is `letter` and may be
one of several. Do not treat `letter` as offboarding.

### Inspect the matter page and its Matter Pages

Sign in as the fixture client, open `/portal/projects`, and select the litigation matter. The fixture client
participates in every sample matter. Each Brand lists only its own matter. The detail page keeps the Project code in the
address bar at `/portal/projects/<code>`.

The show page renders the Matter Pages the sample repository declares under `pages:` in `navigator.yaml`. Each page sits
under the Project's code, which gives the sample a complete path from repository to matter-specific browser surface.

---

Ask the room to identify what the client can see from this page and what the firm-side matter view adds for the team.

### Make a sample-project change

The sample repository declares its Navigator Project in `navigator.yaml`:

```yaml
version: 26.10.17
project:
  name: sample-litigation
  host: staging.example.test
```

This is the manifest shape. Keep the checkout's own pinned version and deployment host when doing the exercise.

Edit the sample project, run the refresh command, restart `web`, and reload the matter URL. Boot validates the manifest,
stages the source, and stores the declared `pages:` against the declared Project.

That manifest is the whole reason three staged repositories cannot collide. Each is staged in a directory named for its
matter, but boot re-reads the manifest rather than trusting the directory, and refuses a checkout naming a different
Project — because accepting one would put one client's pages on another client's matter.

---

Make one small change to a declared page, refresh, and show the reloaded matter page. The manifest name remains
`sample-litigation`.

## Use the Project's forge

### Git is track changes for the whole folder

Every Project repository is a Git repository. Git records each change to every file in the matter's folder: who made it,
when, and why. The rest of this section uses a handful of Git words; each maps to work a lawyer already does.

| Git | What it is in a matter |
| --- | --- |
| Commit | A saved redline that records who, when, and why |
| Branch | A working draft that leaves the controlling version alone |
| Pull request | Sending the redline to the reviewing lawyer, with margin comments |
| Merge | The reviewer accepts the redline into `main`, the controlling version |
| History | The folder's docket: every accepted change, in order |
| Clone | A full copy of the file, history included |
| Conflict | Two people redlining the same sentence; a person decides |
| Gate | The clerk who rejects a nonconforming filing before it lands |

Git holds the folder's text. It does not hold the documents themselves: `blobs/` keeps an exhibit list, and Navigator
keeps the exhibits.

---

Open one file in the sample repository's history on the forge and read who changed it and why. Then have two attendees
edit the same sentence on separate branches and open pull requests, so the room sees the second one stop on a conflict.

### Optional: work the folder with jj

Jujutsu (`jj`) is a second front end over the same Git repository. The forge, the gate, and protected `main` still see
plain Git; what changes is the attendee's own desk. Every edit is saved as it happens, any step can be undone, and a
conflict is recorded in the change instead of stopping work. One command installs jj with Homebrew on macOS, adds it
beside `.git`, and copies the checkout's Git author and signing settings:

```bash
navigator jj setup
```

| jj | What it is in a matter |
| --- | --- |
| Change | A redline that keeps the same name however often it is revised |
| Bookmark | The tab on a redline the forge reads as a branch; it stays put until moved |
| `jj undo` | Withdraw the last step, whatever it was |
| `jj op log` | The desk's own docket: every step taken in this checkout, by a person or an agent |
| Recorded conflict | Two redlines of one sentence, kept side by side until a person decides |

A bookmark is the one habit to learn. It does not follow new changes the way a Git branch does, so a push after a
revision sends the old one unless the bookmark is moved (`jj bookmark set`). `jj git push --change @` avoids the
question: it names a fresh bookmark `push/<change-id>`, the namespace `navigator project repository push` already uses.

---

Run `navigator jj setup` in the sample checkout. Edit a file, then `jj st` and `jj describe -m "why"`, and push with `jj
git push --change @`; open the pull request from the `push/` bookmark on the forge. Repeat the conflict exercise with
`jj git fetch` and `jj rebase -d main@origin`, and read the conflict in `jj log`. Revise the change and push without
moving its bookmark, so the room sees the stale push, then fix it with `jj bookmark set`. Finish by deleting a file on
purpose, running `jj undo`, and reading the step back in `jj op log`.

### Sign in, then receive repository access

Forgejo hosts every Project repository, its pull requests, and its CI. Open the repository URL recorded on the Project
rather than guessing its host. Reach Forgejo from a device enrolled in the Firm tailnet: the Forgejo host answers only
the tailnet's fixed egress, and an off-tailnet connection gets HTTP 403 for the web UI, the API and Git over HTTPS.

Sign in through the installation's identity provider with a verified address in an allowed domain. Registration creates
an account; repository access is a separate grant. Navigator Project participation and Forgejo repository permissions
are separate checks. Git access is HTTPS only.

Then give the checkout a short-lived Git credential for the Forgejo origin:

```bash
navigator forgejo login
```

It signs in to Navigator and stores a fresh credential for each Forgejo origin the checkout's remotes name. Pass
`--host <host>` to choose the Navigator site and `--forge <origin>` to cover an origin no remote names yet.

The tailnet is the path for people. Machines take another path: the runner Jobs that run a Project's gate and `cd`, and
Navigator itself, reach Forgejo through a reserved fixed egress address the Forgejo policy allows, or through the
in-cluster Forgejo service. An attendee never needs a runner's access, and a runner never needs a tailnet device.

---

Open the synthetic Project's repository link from an enrolled device, then try the same link off the tailnet and read
the 403. Confirm the signed-in account has explicit access to that private repository. Keep the local Navigator fixture
login separate from the forge's sign-in flow.

### Point origin at the recorded repository

The checkout's `origin` fetch and push URLs must equal the Project's recorded `repository_url` exactly: `https`, no
`.git` suffix, and no username. Read the recorded URL from the Project page or `navigator project status <code>`, then:

```bash
git remote set-url origin https://forge.example.test/example-firm/sample-litigation
git remote set-url --push origin https://forge.example.test/example-firm/sample-litigation
git remote -v
```

`navigator sync` reports a checkout whose origin names another repository.

---

Compare `git remote -v` with the Project page character by character before the first push.

### Send a change through the same gate

Make a change and read `navigator.yaml`: its version pins the CLI, `project.name` identifies the Project, and
`project.host` names its deployment. Check it locally, then land it:

```bash
navigator project gate
navigator jj push
```

`navigator jj push` publishes a signed topic, opens the pull request, and follows the required `gate / gate
(pull_request)` check from `.forgejo/workflows/gate.yml`, the protected squash merge, and the
`.forgejo/workflows/cd.yml` run on the exact merge commit. It returns only when `cd` has concluded. A missing, skipped,
or failed gate blocks the merge. Repository access does not grant a direct push to `main` or permission to change its
protection.

Before it pushes, `navigator jj push` checks only the document Pointers the change adds, edits or removes against their
live documents, and prints each Pointer it verifies. The required gate still checks the whole committed tree. To run the
whole-Project document check before pushing, ask for it:

```bash
navigator jj push --full-document-check
```

A Project whose recorded repository is still on GitHub has not been cut over, and this lane does not land changes there.
An operator cuts it over first; see the Operating Navigator workshop.

---

Use a synthetic change to inspect a failing gate and its explanation. Correct the input and land the rerun with
`navigator jj push`.

### Read a run

Each run's page on Forgejo shows its number. An operator reads every job log of that run, here run 12:

```bash
hudson ops forgejo logs example-firm/sample-litigation --run 12 \
  --url https://forge.example.test/ --context <context>
```

The `cd` run's notify step posts the main-push notice to the Project's private Slack channel, linking the merged commit
and its pull request. Document YAML points to Navigator-managed objects. Keep legal-document bytes in that object store
rather than adding them to Git or LFS.

---

Find the run that `navigator jj push` followed, read its log, and find the notice in the Project channel. Do not upload
a legal document to a pull request or paste it into a notification.

## Reach the Firm workspace over Tailscale

### Choose the right URL

Use the matter’s Brand host for either view.

- **Client Portal (`/portal`)**. Clients can reach their links over the public internet. They sign in to open
  the Projects they participate in.
- **Client MCP (`/portal/mcp`)**. Clients connect over the public internet with a client MCP credential scoped to their
  Projects.
- **Firm workspace and MCP (`/app` and `/app/mcp`)**. Connect through the Firm’s tailnet when enabled. Use a Firm
  account or credential that has permission for the action.

When the deployment enables the Firm boundary, Cloud Armor admits traffic to `/app` from the configured egress
addresses. Tailscale routes enrolled devices through those addresses. Clerk, Lawyer, Admin and Owner accounts still need
their Navigator permissions. Clients use their Brand’s `/portal` links without enrolling in the Firm network.

---

From outside the tailnet, sign in as the synthetic client and open the matter, its conversations and a sample document.
Follow the links from the Portal and confirm that the browser makes no `/app` requests. If you connect Client MCP, use
the Brand’s `/portal/mcp` URL and an authorized client account.

Open the same Project through `/app` from an enrolled device. On a hosted deployment with the Firm policy attached, an
off-tailnet request to `/app` receives HTTP 403. Use an authorized test account for each view.

### Check your machine

Install one Tailscale app, sign in with your Firm account, and list the exit nodes:

```bash
tailscale version
tailscale status
tailscale exit-node list
```

`status` lists the egress nodes as `offers exit node`. If `exit-node list` prints `no exit nodes found`, check two
things:

- **The tailnet policy names a different login.** Ask a Firm admin to add the account `status` shows to the policy group
  that may use the egress.
- **The CLI drives a second, signed-out Tailscale app.** Keep one app in `/Applications` and run `tailscale status`
  again.

---

Have each attendee check their login with `tailscale status`. If the Firm uses selected exit nodes, confirm that its
assigned node appears in `tailscale exit-node list`. An app connector can work without an exit node in that list.

### Route through an egress node

Follow your Firm’s connection instructions. If it uses an app connector, accept the routes it advertises for the Brand
host. If your Firm uses a selected exit node for Navigator, select the assigned node and confirm the egress with your
operator:

```bash
tailscale set --exit-node=<egress-node>
curl -s https://ifconfig.me
```

Open `/app` on the staging host and sign in. Clear a manually selected exit node after the exercise:

```bash
tailscale set --exit-node=
```

---

Open the client’s `/portal` link separately and confirm that it works without the Firm connection. Clearing a selected
exit node leaves app connector routes active. Use an independent off-tailnet connection for this comparison. Keep node
names, addresses and any evidence from a live Firm in its private inventory.

## Open a real Project

Every exercise so far works the one seeded matter. Opening a *new* Project is a different, less-worked path — walk it
once so the room can tell "the fixture already did this" apart from what a lawyer actually does to start a real
engagement.

### Fill the matter-open form

A lawyer-tier account reaches the form at `/app/projects/new`. It asks for a name, a code, an Entity, a description,
scope of services, the client DRI, and a required conflict-check attestation. Navigator stores the code exactly as
typed. The code is unique within the firm, and a code already in use by another matter is refused rather than silently
resolved, because it is a coordinate the caller already committed to elsewhere (a repository's `navigator.yaml`, a Drive
folder name).

---

Fill the form live against a throwaway name so the room sees every required field before it submits. Do not open a real
matter in the shared room database.

### Provision the repository and Drive folder — a separate step today

The browser form does not provision the Project's repository or Drive folder by itself. Every other way of opening a
Project — the JSON API, the CLI, the MCP tool — provisions both surfaces as part of opening; the browser form only
writes the matter row. Immediately after submitting, `/app/projects/<code>` names no repository yet.

Close that gap from the matter page's admin retry, or from the CLI:

```bash
navigator project setup <code>
```

This creates — or adopts, if one already exists — the private `<firm-slug>/<code>` repository on the deployment's
Forgejo and the Drive folder, seeds the repository with the scaffold, and records the repository URL on the row.

---

Run `reconcile` live and point out the row had no repository URL until this step. Contrast it with the JSON API, CLI,
and MCP paths, which provision both surfaces synchronously as part of opening.

### Populate the repository

Clone the repository from its recorded URL. Its shell came from the scaffold: `AGENTS.md`, `.agents/skills/`,
`README.md`, a nested `navigator.yaml` naming this Project and host, `drafts/`, and the two Forgejo workflows,
`.forgejo/workflows/gate.yml` for pull requests and `.forgejo/workflows/cd.yml` for pushes to `main`. Nothing lives
under `.github/`. To restore any canonical file the scaffold owns, run:

```bash
navigator project repository sync-skills
```

This writes no application; the matter's pages are declared in `navigator.yaml`. Add the starting Draft under `drafts/`
and land it with `navigator jj push`.

---

Show the room the files the scaffold wrote, then land one Draft through the gate before moving on.

### Stage a document and sync it

The repository shell above does not write `documents/` or `blobs/`. They are the two root-level document folders in
every Project repository, alongside `templates/`. `blobs/` holds one committed YAML pointer per document, and
`documents/` holds the bytes, staged for upload or pulled down for reading; the root `.gitignore` keeps the whole of
`documents/` out of Git. Neither is a second document store. Git keeps the pointer; Navigator keeps the bytes. Drop a
local file below `documents/`, list what a sync would do, then run it:

```bash
navigator project sync --dry-run
navigator project sync
navigator project gate
```

Against a staged `documents/exhibits/exhibit-a.png`, the dry run prints one line per staged file and a count, and
changes nothing:

```text
would upload documents/exhibits/exhibit-a.png
1 upload planned
```

The real run derives the document slug from its path below `documents/`, uploads the bytes through Navigator's
authenticated API, and writes `blobs/exhibits/exhibit-a.png.yaml` only after the upload succeeds. The pointer records
`kind`, desired `visibility`, current revision metadata, and the previous asset id when the chain has one. It never
contains an object-storage coordinate or legal-document bytes; object storage and the `assets` revision chain remain
authoritative. Folder conventions infer `filing` for `pleadings/`, `exhibit` for `exhibits/`, and `agreement` for
`agreements/`; other paths use `unclassified`. Visibility defaults to `internal`.

The real run needs a stored login — `navigator site login --host <host-or-url>` — and a matter with that code visible to
the account. `--dry-run` needs neither. The root `.gitignore` ignores `/documents/`, but an ignore rule only keeps
untracked files out of a plain `git add`; the gate is the control. `navigator project gate` rejects every tracked file
below `documents/`, and every file below `blobs/` that is not a `*.yaml` pointer:

```text
./documents/exhibits/exhibit-a.png: error: `documents/` is Git-ignored: legal documents and raw document bytes must not be committed, and each document's `*.yaml` pointer belongs under `blobs/`
```

---

Stage one throwaway file under a synthetic `acme` checkout and run the dry run first, so the room sees the plan before
anything moves. Run the real sync only against a matter the signed-in account can see; the seeded sample matters work.
Open the emitted `.yaml` under `blobs/` and point out what it does not contain. Finish by force-adding a raw file on
purpose (`git add -f`) and running `navigator project gate` so the room meets the gate error here, with context, rather
than on their first real upload.

### Work in a Project with Jujutsu

Keep each local checkout directly under the configured workspace root. Start in that top-level folder for workspace
commands. Jujutsu (`jj`) can work alongside Git in a colocated checkout, so the Project keeps its Git remote.

```bash
cd sample-litigation
jj git init --colocate
jj status
jj log
```

A `jj` change is a revision you can edit. A bookmark names a revision and can track a Git branch on the forge.

Run `jj git fetch` to update remote bookmarks. Review incoming changes and update your working copy.

Run `navigator project sync` to read the current document pointers.

---

Use an existing synthetic Git checkout for this exercise. Show a change, its bookmark, and the corresponding pull
request on the forge. Then run the document sync exercise from the same checkout.

### Pull a fresh checkout's documents

`navigator project sync` also fills a fresh clone: it downloads each committed pointer's own revision into
`documents/<slug>`, and discovers live documents the checkout has no pointer for. A fresh clone carries the pointers
under `blobs/` but no bytes; sync is what fills them back in without a manual `document get` per pointer.

```bash
navigator project sync --dry-run
navigator project sync
```

The dry run compares each pointer's recorded `sha256` against the local file — no login, no network call — and lists
what would change:

```text
would pull documents/exhibits/exhibit-a.png
1 pull(s) planned
```

The real run downloads through the same authenticated API `sync` uses, verifies the bytes against the pointer's own
`sha256`, and writes them to the staged path. A file whose digest already matches is left alone, so running `pull` again
after a full checkout prints `0 pulled`. It hydrates only: a live document the checkout carries no pointer for is
`sync`'s lane, not `pull`'s. A pointer the signed-in account cannot read is reported, not silently skipped.

`pull` is all-or-nothing for document bytes. It first downloads every missing or stale revision into a task-owned
temporary staging area, then publishes the staged files only after every pointer is present, authorized, downloaded, and
verified against its `sha256`. If a pointer vanishes, access is denied, a download fails, or a digest mismatches, the
command fails without changing any pre-existing target bytes and without creating any newly hydrated target. Writing a
missing root `.gitignore` is outside the document-byte guarantee. Correct the failure and rerun `pull`: a successful run
hydrates the complete set, and the next run reports `0 pulled`.

---

Delete the exhibit `sync` just uploaded, run `pull --dry-run` so the room sees the plan, then the real `pull` and show
the restored bytes are identical. Run `pull` a second time and point out the `0 pulled` — the digest check, not a
re-download, is what makes a repeated `pull` cheap.

### Matter Pages are a separate, later decision

Not every Project needs client-facing pages. When one does, it declares them under `pages:` in `navigator.yaml`, and
`navigator project pages init` prints a proposed block. The matter show page renders them; there is no application to
build.

---

Skip declaring pages for this walkthrough. Name `navigator project pages init` as the step a real Project would use once
one is actually needed.

### Verify

```bash
navigator project doctor --project <code>
navigator project drift --dir ~/neon-law
```

`doctor` reports whether this machine and this Project's coordinates agree — the repository URL and the Drive folder.
`drift` reconciles a machine's checkouts against every live Project row.

---

*Walk the sequence once against a throwaway code, pointing out exactly where the browser form stops and the CLI takes
over. Do not open a real matter in the shared room database — this is a narration, not a room exercise.*

## Wrap Up

### Verify the room

Run the browser and accessibility gate against the sourced environment:

```bash
cargo run -p hudson -- dev browser-e2e
```

The gate signs in the local personas, checks the matter surfaces, and exercises the real local browser path. The Rust
suite and feature walkthrough cover the same fixture and its seeded participation rows:

```bash
cargo nextest run --workspace && cargo test -p features
```

The workshop is ready when the litigation matter appears in the intended role view, `/app/projects/sample-litigation` is
the detail URL, and that page renders the sample repository's declared Matter Pages.

---

Close by verifying the same matter path together. The seeded matter, development flow, and browser proof all meet at one
URL.
