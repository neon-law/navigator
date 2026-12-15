---
title: "Nightly Project Update"
description: >-
  A Nightly Project Update is the parent DAG that walks every Project each night and runs tagged child DAGs for
  membership, Slack, repository, and calendar.
---

The daily routine cleanup of every [Project](project.md) in a [Deployment Environment](deployment-environment.md).
Kubernetes starts `NightlyProjectUpdate` at **03:33 UTC daily**. Its UTC date key deduplicates repeat submissions. The
DBOS parent journals the roster and runs a DAG of DAGs with one child per applicable Project and tag.
`NightlyProjectUpdateCalendar` handles calendars. The compatibility worker runs the three shared children,
`NightlyProjectUpdateMembership`, `NightlyProjectUpdateSlack`, and `NightlyProjectUpdateRepository`.

After journaling the roster, both the Restate parent and its opt-in DBOS twin reconcile the folder tree and separate
[Client Submissions](client-submissions.md) root for every open Project, before Slack configuration admission or
posting. A blocked provider or failed Project produces a bounded outcome and the pass continues. This nightly pass
covers the whole open-Project roster. Startup also performs a bounded warmup of at most 100 Projects within 20 seconds.
Closed and archived Projects retain the lifecycle behavior below.

The diagrams show the full composition. Each open Project gets its own set of child DAGs.

```mermaid
flowchart TB
  Clock["Kubernetes CronJob<br/>33 3 * * * UTC"]
  Parent["Nightly Project Update<br/>parent DAG · key = UTC date"]
  Clock --> Parent
  Parent --> Folders["Converge folder trees<br/>every open Project"]
  Folders --> PA["open Project A"]
  Folders --> PB["open Project B"]
  Folders --> PN["remaining open Projects<br/>each with its own child DAGs"]
  subgraph tagsA ["Project A child DAGs"]
    direction LR
    MA["membership"]
    SA["slack"]
    RA["repository"]
    CA["calendar"]
  end
  subgraph tagsB ["Project B child DAGs"]
    direction LR
    MB["membership"]
    SB["slack"]
    RB["repository"]
    CB["calendar"]
  end
  PA --> MA
  PA --> SA
  PA --> RA
  PA --> CA
  PB --> MB
  PB --> SB
  PB --> RB
  PB --> CB
```

A closed or archived Project is not updated. It gets no new channel, invitation, canvas, notice, or repository, and
`membership` archives its recorded internal channel instead. The parent counts a failure per Project and tag and
continues the other children. Directory emails and Slack identities stay inside the journaled operation. The parent
records aggregate counts in DBOS and worker logs. The Slack child posts directly to the private Project channel.

## Tags

The tag set is closed. Adding a tag is a glossary change in the same PR as the child DAG. The following responsibilities
describe the children, including work not yet implemented.

`membership` — create or adopt the **internal** Slack channel (`navigator-<code>`, or `staging-<code>` on a simulated
deployment) with the owning Firm's Slack bot. Invite the Lawyer [DRI](directly-responsible-individual-dri.md) and the
other Firm-side Project participants, and remove channel members the Project no longer names. On a simulated-matters
deployment, a participant whose profile keeps demo matters out (`person.simulated_matters_hidden`) is not a member.
Removal waits until every assigned email resolves in Slack, so a lookup gap never empties a channel. Prefer recorded
Slack identities. The reconciliation targets the internal channel.

`slack` — upsert the internal channel's one canvas: synopsis, Client DRI emails, Lawyer DRIs, portal
`/app/projects/{code}/portal/`, and basic handles (code, status, repository URL when recorded). A later run edits the
same canvas. Post a daily notice with the recorded repository's latest default-branch commit date and a commits link,
plus the open Deadlines that are ready to share: up to 10 overdue, then up to 10 due in the next seven days, each with
its title, date, and a *hard* or role mark, and a count of the rest. Notes and authority text stay on the matter page
and the calendar event. Timed Deadlines show the Project time and the Slack reader's local time. The notice lists open,
assigned Tasks due today in the Project's time zone. It mentions the assigned firm-side Clerks, Lawyers, Admins, and
Owners when one of those Tasks is due today or an open Deadline is due within 24 hours. The notice also lists up to 20
events from the verified private Project Calendar over the next seven days. It skips Deadline mirrors and events marked
private or confidential. The notice reports any provider failure.

Canvas failure does not suppress the notice. The DBOS child also syncs an excerpt of up to 250 characters to the private
channel description. Clearing the Navigator description clears a channel description written by the bot on the next run.
A Project with a blank description preserves a manually written channel description. The canvas carries the full text.
Description, repository, Deadline, and calendar content stays inside the steps that use it. The workflow journals
outcomes. The bot needs `groups:write` or `groups:write.topic` to set the channel description.

`repository` — create or adopt the private repository and record its URL. Read `navigator.yaml` `version:` against the
running Navigator release. The recorded URL selects the forge, with the deployment default used before a URL is
recorded. On GitHub a stale pin is only reported. On Forgejo the tag uses the Project's own Firm client. Once the
repository has a head commit, it reconciles the [Repository Governance](repository-governance.md) every night. For a
stale pin, it opens one pull request per release on `navigator/update-<release>`, rewriting only `version:`, with squash
auto-merge waiting for the gate. A re-run reuses the open pull request, and a closed one is not reopened. Nothing is
pushed to `main`. The report counts update pull requests opened, awaiting merge, and declined, and the repositories
whose governance was repaired. Participation is never copied onto the forge.

`calendar` — create or adopt the owning Firm's private Project Calendar and mirror its stored [Deadlines](deadline.md).
Reconcile calendar access and event titles against current Firm-side assignments. Each DBOS child uses the same Project
write lock as the on-demand mirror and the periodic membership job. A failed child is counted and the Project's Slack
notice can still run.

```mermaid
flowchart LR
  subgraph membership ["tag: membership"]
    direction TB
    M1[Ensure internal channel] --> M2[Invite firm-side people]
  end
  subgraph slack ["tag: slack"]
    direction TB
    S1[Upsert internal canvas] --> S2["Post: repository and stored deadlines"]
  end
  subgraph repository ["tag: repository"]
    direction TB
    R1[Create or adopt repository] --> R2[Reconcile governance]
    R2 --> R3[Read navigator.yaml pin]
    R3 --> R4["Stale: update pull request<br/>squash auto-merge"]
  end
  subgraph calendar ["tag: calendar"]
    direction TB
    C1[Verify private Project Calendar] --> C2[Mirror stored Deadlines]
    C2 --> C3[Reconcile access and event titles]
  end
```

The customer Slack channel (`project.external_slack_channel_url`) is a different handle. No tag writes it.

- Clock: [`docs/cronjobs.md`](../cronjobs.md)
- Journal: [`docs/durable-workflows.md`](../durable-workflows.md)
- Membership child:
  [`membership.rs`](../../workflows-service/src/nightly_project_update/membership.rs)
