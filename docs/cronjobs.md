# Scheduled jobs

The application deployment ships two Kubernetes CronJobs in the `navigator` namespace. Each submits an authenticated,
idempotent invocation to the private DBOS endpoint in the web deployment.

| CronJob | Cadence | Work |
| --- | --- | --- |
| Nightly Project Update | 03:33 UTC daily | Sync open Project calendars, guests, Slack channels and repositories. |
| YouTube comments poll | Every 15 minutes | File new audience comments in the firm inbox. |

The deployment and the lawyer console at `/app/admin/schedules` use the same manifest list in [the scheduled trigger
overlay](../examples/deploy/k8s/exports/kustomization.yaml). The NetworkPolicy admits only the two trigger pods to the
private DBOS port. Each trigger reads its bearer from the deployment's web Secret. Keep the bearer out of the manifest.

DBOS runs the other application schedules from PostgreSQL. See [durable workflows](durable-workflows.md) for the
executor and its recovery behavior. PostgreSQL backups have a separate [operational
schedule](../k8s/postgres/backup/kustomization.yaml).

## Daily Project forge maintenance

DBOS runs `daily-project-forge-parity` at 4:44 a.m. America/New_York. For each open or pitch Project, it verifies both
private repositories and their main revisions. It can fast-forward the mirror from the recorded primary. It records
divergent branches, unverified destinations and missing credentials for investigation.

After verifying parity, the schedule compares the Project manifest with published stable releases. It queues the next
release in order. Each Project, release and starting revision identifies one durable job. See the [maintenance worker
setup](../scripts/project-maintenance/README.md) for the CLI and Vertex repair queues.

## Assistant Chat retention

DBOS runs `daily-assistant-chat-purge` at 04:05 UTC to delete expired [Assistant Chats](glossary/assistant-chat.md) and
their turns from the live database. The Cron schedules page can start the same workflow immediately.

## Publishing

The release workflow builds each trigger from `images/Containerfile.trigger` and publishes a versioned image. `hudson
ops ship` pins the trigger images to the selected release. Add trigger manifests, runtime configuration and
operator-facing copy together when introducing a new CronJob.

## Nightly Project Update

The [Nightly Project Update](glossary/nightly-project-update.md) CronJob starts `NightlyProjectUpdate`; its UTC date key
deduplicates repeat submissions. `NightlyProjectUpdateCalendar` handles calendars, and the compatibility worker runs the
three shared children, `NightlyProjectUpdateMembership`, `NightlyProjectUpdateSlack`, and
`NightlyProjectUpdateRepository`. After journaling the roster, both the Restate parent and its opt-in DBOS twin
reconcile the folder tree and separate [Client Submissions](glossary/client-submissions.md) root for every open Project,
before Slack configuration admission or posting. The DBOS completion report counts verified, skipped, blocked, and
failed Drive checks across the open-Project roster. Startup also performs a bounded warmup of at most 100 Projects
within 20 seconds. The parent records aggregate counts in DBOS and worker logs.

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

### Slack notice and canvas

The `slack` child's canvas carries the synopsis, Client DRI emails, Lawyer DRIs, portal `/app/projects/{code}/portal/`,
and basic handles (code, status, repository URL when recorded); a later run edits the same canvas. The daily notice
carries the recorded repository's latest default-branch commit date and a commits link, plus the open Deadlines that are
ready to share: up to 10 overdue, then up to 10 due in the next seven days, each with its title, date, and a *hard* or
role mark, and a count of the rest. Notes and authority text stay on the matter page and the calendar event. Timed
Deadlines show the Project time and the Slack reader's local time. The notice lists open, assigned Tasks due today in
the Project's time zone. It mentions the assigned firm-side Clerks, Lawyers, Admins, and Owners when one of those Tasks
is due today or an open Deadline is due within 24 hours. The notice also lists up to 20 events from the verified private
Project Calendar over the next seven days. It skips Deadline mirrors and events marked private or confidential. The
notice reports any provider failure.

Canvas failure does not suppress the notice. The DBOS child also syncs an excerpt of up to 250 characters to the private
channel description. Clearing the Navigator description clears a channel description written by the bot on the next run.
A Project with a blank description preserves a manually written channel description. The canvas carries the full text.
The bot needs `groups:write` or `groups:write.topic` to set the channel description.

### Repository pin

For a stale `navigator.yaml` `version:` pin, the `repository` child opens one pull request per release on
`navigator/update-<release>`, rewriting only `version:`, with squash auto-merge waiting for the gate. A re-run reuses
the open pull request, and a closed one is not reopened. The report counts update pull requests opened, awaiting merge,
and declined, and the repositories whose governance was repaired.
