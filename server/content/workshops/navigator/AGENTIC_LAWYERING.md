---
kind: workshop
title: "Agentic Lawyering"
description: Use Neon Law Navigator to guide an LLM to solve legal problems.
---

# Agentic Lawyering

A talk for the DBOS and cloud-native communities, and programmers in general. We introduce the open-source tools
Navigator builds on, then tell four stories about one matter, the durable workflows under it, one firm, and the people
it is for. Presenter notes stay below each divider.

- Standing on the Shoulders of Giants
- I. One matter: an Oregon probate
- II. Notation workflows on DBOS
- III. One firm: firm management
- IV. The people it is for

## Neon Law Navigator

### What Navigator does

![Navigator connects the tools around a Project.](img/agentic-lawyering/navigator-project-center.png)

---

My name is Nick. Navigator is the open-source platform my firm runs on. Every day we ask, what can we automate today to
improve tomorrow?

### Agenda

- Standing on the Shoulders of Giants
- One matter: an Oregon probate
- Notation workflows on DBOS
- One firm: firm management
- The people it is for

---

We start with the open-source tools under Navigator. Then we follow one client and one document, look at the workflows
that move it, zoom out to the firm, and end with why any of it matters.

## Standing on the Shoulders of Giants

### Spend tokens where they count

- Retrieve the context each task needs.
- Build on tools with communities that keep them reliable at scale.

---

Model calls are a recurring cost. Every extra page we send takes tokens, and a larger prompt can bury the passage that
matters. Use the database to narrow the search before asking the model to read. Favor mature tools with maintainers,
shared knowledge, and years of use under load.

### PostgreSQL is the foundation

- A widely used database with decades of development.
- Transactions and constraints protect Projects, People, and Deadlines.

---

A transaction commits related changes together. A foreign key can keep a Deadline tied to a valid Project. DBOS also
stores workflow checkpoints in PostgreSQL, so a workflow can resume from completed steps after a restart.

[PostgreSQL](https://www.postgresql.org/about/)

### PostgreSQL follows relationships

- Apache AGE adds graph queries inside PostgreSQL.
- Follow relationships across the firm for a conflicts check.

---

Start with a prospective client. Follow a stored connection to an organization, then look for a connection to an
existing client. A match gives the lawyer a relationship to review. The graph lives alongside the relational records.

[Apache AGE](https://age.apache.org/)

### PostgreSQL can search by meaning

- pgvector stores and searches embeddings in PostgreSQL.
- Send the most relevant passages to the model and spend fewer input tokens.

---

An embedding represents a passage or query as a vector. A search for a promise to pay can surface a clause about payment
obligations even when the wording differs. Retrieve a few relevant passages and give the model that context.

[pgvector](https://github.com/pgvector/pgvector)

### Kubernetes keeps workloads portable

- Widely adopted APIs define how workloads run, connect, and store data.
- Run the same core workloads locally or on another cloud.

---

A Deployment, Service, or StatefulSet means the same thing in KIND and in a hosted Kubernetes cluster. We use those
building blocks in both. The environment supplies details such as the load balancer, TLS certificates, and disk class.

[Kubernetes overview](https://kubernetes.io/docs/concepts/overview/)

### How a request reaches Navigator

![Public HTTPS reaches the web pods. PostgreSQL stays inside Kubernetes.][kubernetes-request-path]

[kubernetes-request-path]: /public/workshops/navigator/agentic-lawyering/kubernetes-request-path.svg

---

The browser sends HTTPS to the public load balancer. Kubernetes Ingress defines how that load balancer routes requests
for the web Service to Navigator's pods. The pods contact PostgreSQL through an internal Service. The database
StatefulSet uses a persistent volume claim to keep its data across pod replacements.

[Kubernetes Icons Set](https://github.com/kubernetes/community/tree/ca9c16c32363fbb19eec444108f8d3e3cac467a7/icons) by
the Kubernetes community, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Icons resized for this diagram.

### OpenTelemetry follows work across services

- Trace context links the caller and receiver.
- Timings and status show where a request waits or fails.

![Example trace. The trigger spans 0 to 140 ms. The endpoint spans 20 to 120 ms.][workflow-trace]

[workflow-trace]: /public/workshops/navigator/agentic-lawyering/workflow-trace.svg

---

When a trigger calls Navigator's workflow endpoint, it passes trace context in the HTTP headers. The receiving span
joins the same trace. The time bars show what happened on each side of the call. We record timing and outcome while
keeping client content out of telemetry. OpenTelemetry gives us a common format across services and backends.

[OpenTelemetry context propagation](https://opentelemetry.io/docs/concepts/context-propagation/)

### Choose Apache 2.0 or MIT

- Use, adapt, and share Navigator under either license, including commercially.
- Both are permissive. Apache 2.0 includes an express patent grant.

---

The choice is yours. Use the license that fits your project and keep the required notices when you redistribute it.

[Apache License 2.0](https://www.apache.org/licenses/LICENSE-2.0.html)

[MIT License](https://opensource.org/license/mit)

### Don't gatekeep

- Anyone can build what we build. Community is what lasts.
- Use our free legal tools. Work with us if affordable legal services help.

---

I used to work at Apple. I support licensing Navigator this way because I want everyone to use it and benefit from it.
You can build on it whether or not you hire us.

## One matter: an Oregon probate

### An Oregon Probate

- Bigfoot passed away.
- One of their four children, Littlefoot, contacts our firm.
- Bigfoot had no will, what happens next?

---

Littlefoot was the primary caregiver and worries about what his siblings will inherit. What facts would a lawyer need
before advising him? Use synthetic answers and an unsigned draft. The packet's eligibility requirements need separate
review; caregiving alone does not establish inheritance rights.

[Oregon Judicial Department packet](https://www.courts.oregon.gov/forms/Documents/ProbateSimpleEstate.pdf)

### Intake

- Littlefoot's email lands in the inbox at `/app/inbox`.
- Navigator matches the sender to a Person.
- He books a consultation through the firm's booking link.
- With his consent, the recording becomes the transcript.

![The inbox, with Littlefoot's email at the top](img/agentic-lawyering/inbox-list.jpg)

---

Every channel arrives in one queue. Automation records who wrote and when; it never invents a relationship that a
conflict check relies on. The transcript stays on the Project's private Notion page.

### Littlefoot's email

![Littlefoot's email, waiting to be assigned to a Project](img/agentic-lawyering/inbox-email.jpg)

---

The message arrived through the Vesta address and is not yet assigned to a matter. Nobody can reply until it is assigned
to a Project with a participating lawyer or clerk.

### Creating the Project

```bash
navigator project create \
  --name "Estate of Bigfoot" \
  --code bigfoot-probate-or \
  --client-email littlefoot@example.com \
  --jurisdiction Oregon --attest
```

- The code is permanent and names the repository.
- `--attest` records the conflict check; it is never defaulted.
- The client must already exist as a Person.

![The Estate of Bigfoot Project page, with its Matter Pages](img/agentic-lawyering/estate-of-bigfoot.jpg)

---

Creating a Project opens the matter, its repository, and its `navigator.yaml`. The lawyer attests that the conflict
check is clear; the command refuses to guess.

### What makes a Notation

![Questionnaires, Workflow, and Templates form a three-arrow loop](/public/workshops/navigator/notation-cycle.svg)

---

The questionnaire collects the facts and choices. The template combines those answers with reusable Clauses to produce
the document. The workflow governs what happens next, including lawyer review, signature, and filing. For Littlefoot's
retainer, the template supplies the agreed structure and the questionnaire supplies the scope of this engagement.

### Notations: onboarding

```yaml
kind: onboarding
workflow:
  BEGIN: intake_persisted__client
  intake_persisted__client: lawyer_review
  lawyer_review:
    approved: generate_pdf__retainer_pdf
    changes_requested: reask__client
  generate_pdf__retainer_pdf: sent_for_signature__pending
  sent_for_signature__pending:
    signature_received: END
```

---

A Notation is our computable document: Markdown with YAML frontmatter that declares the questions to ask and the
workflow to run. This is the shape of the onboarding letter. Every path to a signature runs through lawyer review.

### Notations: the court's PDF form

```yaml
kind: filing
output: form
origin_url: https://www.courts.oregon.gov/forms/Documents/ProbateSimpleEstate.pdf
questionnaire:
  BEGIN:
    _: person__client
  person__client:
    _: person__decedent
```

---

The same format fills a court's own PDF. Our New York probate petition already works this way: each question maps to a
field on the official form. Oregon is not in the catalog yet. Bigfoot's matter is how the Oregon form notation gets
written, reviewed, and kept.

### MCP: bring your own model

- Navigator speaks MCP, so any capable agent can drive it.
- Claude Code, Codex, Cursor, or the next frontier model.
- The rules live in Navigator, not in the prompt.

---

We do not bet the firm on one vendor. The lawyer's review, the conflict check, and the refusal to guess are enforced by
Navigator, so switching models changes the prose, not the guardrails.

### The agent fills the questionnaire

```text
Using the consultation transcript, answer the onboarding
questions for Littlefoot. Leave anything he did not tell
us unanswered.
```

```bash
navigator project onboard --delivery emailed \
  --answers-from answers.yaml
```

---

The agent drafts the answers over Navigator's MCP tools; the CLI refuses a partial prefill. A missing fact is a question
for the lawyer, not a guess for the model. We use LLMs where they help and ordinary Rust for repeatable work, so it does
not need an LLM call.

### Sending the retainer (DBOS)

```bash
navigator notation envelope prepare <notation-id>
navigator notation envelope send <notation-id>
navigator notation envelope status <notation-id>
```

- Prepare a draft envelope and review the signing fields with the lawyer.
- Send only after the lawyer approves the document, recipients, and fields.
- DocuSign's completion webhook signals the notation's DBOS workflow.

---

Each notation state transition is its own durable DBOS workflow. When Littlefoot signs, the webhook delivers
`signature_received`, and Navigator files the signed PDF and the Certificate of Completion into the Project. A daily
DBOS reconciliation also finds onboarding that stalled.

### Filing with the court

```text
Prepare the Oregon probate packet as a draft notation
from the facts Littlefoot gave us. List every fact we
still need and add the filing deadlines to the Project.
```

- `create_notation`, `answer_notation`, and `create_deadline` over MCP.
- `spawn_legal_council` reviews the draft before the lawyer does.
- The lawyer signs and submits; `navigator project efiling record` files the court's response.

---

The agent prepares; the lawyer files. The council is a drafting review, not an independent lawyer. Navigator keeps each
e-filing transaction and the court-stamped copy with the matter, so the next deadline comes from what the court actually
accepted.

### Google Calendar & Slack

- Every Deadline lands on the Project's calendar.
- Each open matter gets a private Slack channel.
- A nightly DBOS workflow repairs both.

![The deadlines on the Estate of Bigfoot](img/agentic-lawyering/bigfoot-deadlines.jpg)

---

`NightlyProjectUpdate` fans out one child workflow per open Project: membership, calendar, Slack, and repository. A
missed calendar write or a renamed channel is repaired the next night, and a crash halfway through the firm resumes
where it stopped. The DocuSign completion posts to the matter's channel too.

### Matter Pages

```yaml
pages:
  - slug: plan
    kind: estate_plan_console
  - slug: instruments
    kind: document_workbench
  - slug: engagement
    kind: engagement_billing_records
```

---

Each matter declares its Matter Pages in `navigator.yaml`. The lawyer and the client see different lenses on the same
record. Littlefoot signs in on the Brand he hired and sees his own matter, not a generic dashboard.

## Notation workflows on DBOS

### What is DBOS

**Durable execution** means a workflow can resume after a crash or restart.

- DBOS is the Rust library Navigator uses to run durable workflows.
- PostgreSQL stores the result of each completed step.
- On recovery, DBOS reuses those results and picks up at the first unfinished step.

---

If Navigator restarts after it saves a draft but before it asks the lawyer to review it, DBOS reuses the saved result
and continues with the review request. An unfinished step can run again, so external writes need to be safe to retry.

[DBOS Rust workflow guide](https://docs.dbos.dev/rust/tutorials/workflow-tutorial#workflow-guarantees)

### DBOS: the onboarding, drawn

```mermaid
stateDiagram-v2
  [*] --> intake_persisted__client
  intake_persisted__client --> lawyer_review
  lawyer_review --> generate_pdf__retainer_pdf: approved
  lawyer_review --> reask__client: changes_requested
  generate_pdf__retainer_pdf --> sent_for_signature__pending
  sent_for_signature__pending --> [*]: signature_received
```

---

The YAML from Littlefoot's onboarding, as a picture. Every arrow is one durable workflow. Between arrows nothing runs:
the Notation waits in Postgres for a person, the lawyer's approval or DocuSign's webhook, to send the next signal.

### DBOS: one transition, one workflow

```mermaid
sequenceDiagram
  participant P as Lawyer, client, or webhook
  participant I as Worker ingress
  participant W as NotationTransition
  participant D as PostgreSQL
  P->>I: start, signal, or approve
  I->>W: run exactly one transition
  W->>D: take the Notation's advisory lock
  W->>D: compare-and-set notation_machine_state
  W->>W: dispatch the side effect as a step
  W->>D: checkpoint the step
  W-->>I: the new state
```

---

The lock serializes transitions for one Notation, and compare-and-set means a replay after a crash lands on the same
state without overwriting a newer one. A checkpointed step is not exactly-once: an effect can repeat if the process dies
between the send and the checkpoint, so every external write carries its own idempotency key.

### DBOS: waiting on a lawyer

```mermaid
flowchart LR
  A["Agent drafts a court date"] --> R["ReviewCourtDate parks"]
  R -->|"lawyer-reviewed"| C{"Decision in PostgreSQL"}
  C -->|approved| P["Publish the Deadline"]
  C -->|"new revision"| R
```

---

`ReviewCourtDate` parks each draft revision until a lawyer records a decision. The notification only wakes the workflow;
PostgreSQL, not the message, authorizes publication. An agent can propose a deadline. Only a lawyer can make it real.

### DBOS: the daily clock

```mermaid
flowchart TB
  subgraph weekly["Weekly"]
    BC["Sunday 14:00 UTC BillingCanary"]
    CD["Monday 14:00 UTC CeoDigest"]
  end
  subgraph morning["Morning briefs"]
    RI["11:00 UTC ReconcileInvoices"]
    CA["12:00 UTC CeoDigestAlert, weekdays"]
    BD["13:00 UTC BillingDigest"]
    PD["14:00 UTC ProfitDigest"]
  end
  subgraph night["Overnight"]
    RP["03:17 UTC RetentionPurge"]
    NPU["03:33 UTC NightlyProjectUpdate"]
    DM["04:03 UTC DeadlineMirror"]
    NR["04:20 UTC NotationReset"]
    FP["04:44 New York ProjectForgeParity"]
  end
  subgraph often["All day"]
    PA["PurchaseActivation, 5 min"]
    SI["SourceImport, 5 min"]
    PR["ProjectRecovery, 15 min"]
    DS["DeadlineSlackSweep, 15 min"]
    HB["Heartbeat, 6 hours"]
  end
```

---

Each run's workflow ID names its slot, like `NotationReset-2026-11-29`, so two replicas join one run instead of racing,
and a restart resumes the same run. An executor that boots after its slot follows that job's late-start policy: catch
up, or wait for tomorrow. Each deployment turns its schedules on explicitly. `Heartbeat` depends on nothing but Slack,
so a posted line proves the engine itself is alive.

### DBOS: schedules start workflows

```mermaid
flowchart LR
  NPU["NightlyProjectUpdate"] --> MEM["Membership, per Project"]
  NPU --> CAL["Calendar, per Project"]
  NPU --> SLK["Slack, per Project"]
  NPU --> REP["Repository, per Project"]
  FP["ProjectForgeParity"] --> APR["ApplyProjectRelease"]
  LPR["LegalPlanRetainers"] --> ENV["Onboarding envelope"]
  DS["DeadlineSlackSweep"] --> DR["DeadlineSlackReminder"]
```

---

A schedule is a small parent. It reads what is, and starts or enqueues a child workflow for each gap: one per Project
and tag, one release per stale pin, one reminder per Deadline. A child that fails is counted against that Project and
the sweep moves on.

### DBOS: why it simplifies deployment

```mermaid
flowchart LR
  APP["Navigator, with DBOS as a library"] --> PG[("PostgreSQL with Apache AGE")]
  APP --> OBJ[("Object storage")]
```

- No workflow server, no queue broker, no separate cron service.
- Records, the conflict graph, and workflow checkpoints share one database.
- We chose DBOS for its MIT license. We want anyone to be able to run, change, and host the workflow engine.

---

DBOS is a crate we link, not a cluster we run. Its checkpoints live in Postgres beside the matter, so one backup and one
restore drill cover both the records and where every workflow stopped. Documents go to object storage. That is the whole
durable core a small firm or a legal aid office has to operate.

Our previous engine was Restate. Its server uses the Business Source License 1.1. A firm can run its own workflows under
that license, but offering a managed service where others register and invoke their own Restate services is restricted.
Each release converts to Apache 2.0 after four years. With the DBOS Rust library, anyone can build on the same engine we
ship today, including someone who wants to host it for others.

[DBOS Rust license](https://github.com/dbos-inc/dbos-transact-rust/blob/main/LICENSE)

[Restate server license](https://github.com/restatedev/restate/blob/main/LICENSE)

### How a Project updates the lawyer and Firm graphs

- A lawyer records a relationship observation in the Project’s Relationship Log.
- Every minute, DBOS checks for changes and updates the lawyer and Firm graphs from the Project log.
- Each derived entry points back to its source. The lawyer reviews any potential conflict.

**ABA Model Rules 1.7 and 1.10(a)** cover current-client conflicts and when a lawyer’s conflict extends to the Firm.

---

DBOS journals one reconciliation step per changed Project. It adds references for the owning Firm and eligible firm-side
users, including the author, the lawyer responsible for the Project, and firm-side participants. A repeat run leaves the
same result. The workflow derives log entries. A lawyer records a typed relationship such as adversity.

Rule 1.7 covers direct adversity and a significant risk of material limitation. Rule 1.10(a) generally imputes conflicts
under Rules 1.7 and 1.9 to other lawyers in the Firm, subject to its exceptions. That is why the check looks across the
Firm even when the relationship was recorded on one Project.

[ABA Model Rules 1.7 and 1.10(a)][aba-conflicts]

[aba-conflicts]:
  <https://www.americanbar.org/content/dam/aba-cms-dotorg/products/inv/book/412676242/chap1excpt-5190567.pdf#page=10>

### 50% fewer Blacksmith CI minutes

- After moving from Restate to DBOS, we used 50% fewer Blacksmith CI minutes.
- With one fewer service to set up, agents can make a workflow change and test it in fewer steps.

**The best way to manage tokens is to do nothing at all.**

---

DBOS runs inside Navigator against PostgreSQL. Agents can edit the Rust workflow and run its focused test against the
PostgreSQL fixture. That takes fewer setup steps and shortens the path from a change to feedback. We leave token
management alone and remove work from the loop.

## One firm: firm management

### Daily reconciliation (DBOS)

Every day we publish a new version of Navigator. How do we update each repo?

- A nightly DBOS workflow compares each Project's `version:` pin to the running release.
- A stale pin gets a one-line pull request with auto-merge armed.
- A re-run finds its own pull request instead of opening another.

![A nightly version-bump pull request set to auto-merge](img/agentic-lawyering/forgejo-bump-pr.jpg)

---

Reconciliation, not orchestration: every night the system compares what is to what should be and closes the gap. The
same pattern repairs calendars, channels, membership, and onboarding.

### navigator.yaml

```yaml
version: 26.11.26
project:
  name: sample-estate
  host: staging.example.test
```

![The sample-estate repository on staging Forgejo](img/agentic-lawyering/forgejo-sample-estate.jpg)

---

This is the pin the nightly workflow bumps. The host selects the site; it does not by itself establish the Firm, Brand,
scope of representation, or access rights.

### Conflicts: write once, in the Project

```mermaid
flowchart LR
  L["Lawyer on the Project"] --> LOG[("Project relationship log")]
  LOG --> R["DBOS reconciliation"]
  R --> A["Lawyer conflict graph"]
  R --> F["Firm conflict graph"]
```

- A lawyer records relationships only inside a Project they work on.
- DBOS derives the lawyer graph and the Firm graph from those rows.
- Each derived edge cites the Project row it came from.

---

Nobody is asked "which scope?" again. The lawyer writes where they learned the fact, and DBOS carries it up: to that
lawyer's own graph and to the whole Firm's. A replay writes nothing new, removing the Project row removes what it
derived, and another Firm sees none of it.

### Conflicts: the firm-wide check

```mermaid
flowchart LR
  N["Proposed client and entity"] --> G["Apache AGE walk, three hops"]
  G --> S["Rust scores each path"]
  S -->|"direct adverse_to a current client"| B["Block the open"]
  S -->|"softer entanglement"| R["Lawyer acknowledges"]
  S -->|"nothing found"| C["Lawyer attests clear"]
```

---

Imputed conflicts under Model Rule 1.10 live on other lawyers' matters, so the check reads across the whole Firm. The
graph can raise a conflict; only a lawyer clears one. Automation adds identity and log entries, never a typed edge, so
an email thread cannot quietly invent the relationship a conflict check relies on.

### Frontier as CEO

- Every morning we ask a frontier model to be CEO for the day.
- It reads the firm's numbers and tells us where to post.
- The model writes around numbers it was given, never instead of them.

---

"Frontier" means whichever model leads that week; the numbers come from Postgres, not the model. The durable half runs
on DBOS: `CeoDigest` emails each Firm's Owners a weekly brief, and `CeoDigestAlert` posts on weekdays when the Firm owes
replies. Today the digest writes its prose with Gemini on Vertex. Each Firm's numbers stay with that Firm.

### Marketing

- A frontier model drafts the post; a person approves it.
- Blog Posts are scheduled as durable DBOS workflows.
- A replayed step never posts twice.

---

The social publisher journals each destination as a step and claims the one public write in the database first. If the
worker dies after Instagram accepted the post, the retry knows. Attorney advertising still gets human review.

### DBOS: estate planning on TikTok and Instagram

```mermaid
flowchart LR
  D["Short estate-planning explainer"] --> A{"Lawyer approves the ad"}
  A --> T["DBOS durable timer until publish time"]
  T --> C["Claim the public write in PostgreSQL"]
  C --> TT["TikTok"]
  C --> IG["Instagram"]
  C --> YT["YouTube"]
  TT --> R["Reconciler settles anything unknown"]
  IG --> R
  YT --> R
```

- Meet people where they already scroll, before a crisis.
- One approved video, scheduled to every channel.
- A restart keeps the timer; a retry never posts twice.

---

Most people who need a will never call a lawyer. We want Vesta to teach estate planning in sixty seconds on TikTok and
Instagram, and make the next step a booking link. The timer's wake time is checkpointed, so a deploy at 2 a.m. does not
lose tomorrow morning's post. Every video is attorney advertising and gets a lawyer's review first.

### Convention over Configuration

- File & folder naming
- Jujutsu branches and pull requests
- Clause library & glossary

---

I learned this from Ruby on Rails: shared conventions help the next person find the work, and the next agent too.

### The more work we do, the better we get

- A reviewed notation becomes a Template.
- A procedure specific to the matter becomes a Project Agent Skill.
- A repeated step becomes Rust instead of a prompt.

---

Bigfoot's estate is the first Oregon probate; it should not be the hardest one. Each matter the lawyer reviews leaves
the next agent run a better place to start.

## The people it is for

### Our north star

Improving access to justice.

![Manhattan](img/guieb-shook/manhattan-1.jpg)

- Every hour we automate is an hour with a client.
- Lower cost means more people we can help.

---

The technology is the means. A grieving family deserves a lawyer who has time to listen.

### Empathy is the job

- Littlefoot is grieving, not filing.
- The agent drafts; the lawyer listens.
- Plain language, clear next steps, no surprises.

---

Nothing on the earlier slides matters if the client feels processed. We automate the paperwork so the conversation can
be human.

### Nick Shook

![Nick Shook](img/guieb-shook/portraits/nick-shook-square.jpg)

---

My courtroom work has mostly been pro bono, including criminal and civil rights matters, but I have not tried a
week-long case.

### Waleed Amer

![Waleed Amer](img/guieb-shook/portraits/waleed-amer-square.jpg)

---

Waleed has tried a week-long case. Software can draft the paperwork; it cannot stand up in front of a jury. Guieb &
Shook is where we send clients.

### Guieb & Shook’s practice areas

- Dispute Resolution and Business Litigation
- Corporate & Governance and Startups & Venture
- Contracts & Commercial and Real Estate
- Estate Planning & Trusts and Privacy & Data Protection

[Explore our practice areas](https://www.guiebshook.com/#practice)

---

Littlefoot came to us about an estate. A founder might walk through the same door with a financing agreement, or a
tenant with a disputed lease. The first question is always what the person needs from us.

### Guieb & Shook

{{slide-brand:guieb-shook}}

---

Guieb & Shook is the law firm behind the work. Navigator helps us give people a place to start and gives their lawyers
more time for the work that needs judgment.

### Navigator for the People

{{slide-brand:neon}}

Free tools for everyday legal paperwork through Navigator MCP.

---

Start with the facts you know and a public template. Navigator helps you prepare a draft for familiar legal tasks. You
can ask a lawyer to review it when you need advice.

### Navigator for the Bar

{{slide-brand:neon}}

Agentic lawyering software, with free access for attorneys who refer cases to us.

---

Connect your matter files, drafts, and workflows in one Project. Navigator helps prepare the work and keeps sources
close enough for the lawyer to verify the result.

### Vesta Estate Planning

{{slide-brand:vesta}}

Flat-fee estate planning for your care, your property, and the people you love.

---

Planning for illness or death can be hard enough. We agree on the work and the fee up front so families can focus on
what they want their plan to say. A basic plan can cover a will, a financial power of attorney, and health-care
directives.

### Daybridge Divorce Law

{{slide-brand:daybridge}}

**$5,000 flat fee** for legal advice and discovery work.

**$500 one-time fee** for a mutual agreement, including unlimited lifetime revisions to the agreement.

Court costs, outside discovery expenses, and AI usage are billed separately.

---

Divorce brings difficult decisions. For a contested divorce, the flat fee is paid in installments and covers the work
set out in the retainer through final judgment. We review conflicts and obtain informed written consent when joint
representation is available.

We encourage you to start AI-assisted requests in your private Navigator matter workspace. The model runs through Google
Cloud Vertex AI, and the legal team tailors the drafts. Your matter team can see the exchange, and model usage is passed
through at cost.

Today we pass through vendor expenses we pay on the client's behalf. We plan to let clients pay discovery providers
directly with an authorized card on file.

### How one model helps across practices

- Probate: turn an intake interview into a family tree and a list of missing facts.
- Contracts: compare two drafts and show which obligations changed.
- Litigation: build a chronology and link each event to the record.

---

LLMs let us start almost any kind of knowledge work with the material a person already has. We can give the same model
an interview, two contracts, or a stack of exhibits. What changes is the question we ask and what counts as a good
answer. In Littlefoot’s matter, we ask which relationships the interview actually establishes. In a contract, we read
the changed clause. In litigation, we open the exhibit behind each date. The lawyer verifies the result and decides what
to do with it.

## Share it

### Open source, for every jurisdiction

- Navigator is MIT or Apache 2.0, your choice.
- Share it with attorneys, legal aid organizations, and other jurisdictions.
- A Template or Project Skill written in one state helps the next.

---

Access to justice does not scale one firm at a time. If you know a legal aid office, a clinic, or a solo practitioner in
another state, send them the repository. Every notation someone else writes is one we did not have to.

### Where the lawyer starts

```text
~/Projects/
├── AGENTS.md
├── .agents/skills/
└── sample-estate/
```

- Read `AGENTS.md` for workspace instructions, such as how to find today’s deadlines across matters.
- Open `.agents/skills/` for procedures the lawyer uses across Projects.

---

Start at the workspace root when the question spans matters. Once Littlefoot calls, open the estate checkout and read
the instructions and skills pinned there. Navigator checks which matters the signed-in lawyer can access.

### Three scopes for Agent Skills

| Agent Skill | Who uses it | Where it lives |
| --- | --- | --- |
| Global Skill | Any Firm | Public Navigator repo, `.agents/skills/<name>/SKILL.md` |
| Firm Skill | One Firm | Its private Forgejo Firm Rules Repository, `skills/<name>/SKILL.md` |
| Project Agent Skill | One matter | Its private Project repo, `.agents/skills/<name>/SKILL.md` |

A **Project Skill** is a versioned jurisdiction and practice-area playbook pinned in `navigator.yaml`.

---

A lawyer in any Firm can use the same steps to check a document against its sources. Navigator ships selected skills
with the CLI so a lawyer can install them in the Projects folder with `navigator sync`.

A Firm can name the reviewer who handles discrepancies across its matters. Once the Firm binds its repository, a
signed-in lawyer runs `navigator sync`. Each authorized Project checkout receives its owning Firm’s skills.

In the sample estate, the lawyer might record the order for reviewing a particular inventory. That procedure travels
with the estate checkout. A Project Agent Skill takes precedence over a same-named workspace skill. Navigator defaults
take precedence over same-named Firm Skills. Use `navigator project skill list` to show the playbook catalog.

### One matter, one Forgejo repository

```text
~/Projects/sample-estate/
├── navigator.yaml
├── AGENTS.md
├── .agents/skills/
├── blobs/
└── documents/
```

- The private Forgejo repository is named `<firm-slug>/sample-estate`.
- A pull request changes the matter’s source. Git tracks document pointers in `blobs/`.
- The local `documents/` folder holds the files and is Git-ignored.

---

To change what Littlefoot sees, edit the Matter Pages declared in this checkout’s navigator.yaml and review the diff in
Forgejo. A lawyer can trace that change to a commit without putting the signed retainer in Git.

### Inside the Bigfoot repository

![Bigfoot’s Forgejo folder listing on main](/public/workshops/navigator/agentic-lawyering/bigfoot-forgejo-tree.jpg)

---

This is the private Forgejo repository for the demonstration. Open navigator.yaml to see which Project it belongs to,
.agents/skills for the procedures an agent can follow, and drafts for the onboarding letter.

### The Bigfoot README

![Rendered README for the Estate of Bigfoot](/public/workshops/navigator/agentic-lawyering/bigfoot-forgejo-readme.jpg)

---

The first paragraph gives a new collaborator the facts of the fictional matter. The next link opens that matter on Vesta
staging for someone with access. The file links below it take the reader directly to the source.

### From time entry to invoice

- Choose a work date and matter. Record the task and the minutes it took.
- Review the time on the matter before preparing an invoice.
- Request a retainer separately so the client can distinguish an advance from fees for completed work.

---

[Open the billing dashboard on Vesta staging](https://staging.vestaestateplanning.com/app/portal). Show the date filter
and Quick entry, then [open the demo matter’s Finances
tab](https://staging.vestaestateplanning.com/app/projects/bigfoot-probate-or/finances) to review time and invoices. Both
links require a staging login with access.

### github.com/neon-law/navigator

If it helps you build something, we’d appreciate a GitHub star.

[github.com/neon-law/navigator](https://github.com/neon-law/navigator) <span role="status" data-github-stars></span>

[![Scan to open the Navigator repository](/public/brand/navigator-github-qr.svg)](https://github.com/neon-law/navigator)

---

I put this in the open so you can point your own agents at it. Browse the repo, borrow what fits, and leave a star.

## Thanks

### Thank you

![The Brooklyn Bridge on an autumn street](img/guieb-shook/brooklyn-bridge-autumn-street.jpg)

[![Guieb & Shook](/public/brand/guieb-shook/favicon.svg)](https://guiebshook.com)

Contact Nick at [nick@guiebshook.com](mailto:nick@guiebshook.com). Attorney advertisement.

---

Back to Littlefoot: the point was never the workflow engine. It was a grieving son getting a lawyer who had time for
him. If you or someone you know needs that lawyer, Guieb & Shook is our new firm.

## Appendix

### Private Slack updates

![A private sample Project channel with routine and urgent updates](img/agentic-lawyering/private-project-slack.png)

---

The nightly post lists open Deadlines and assigned Tasks due that day. It mentions assigned firm-side participants when
a Task is due today or a Deadline is due within 24 hours. Each channel member can choose Just mentions in Slack.
