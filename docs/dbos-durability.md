# DBOS durability

Navigator runs [durable execution](glossary/durable-execution.md) in the DBOS executor hosted by the web application.
PostgreSQL stores workflow state and checkpoints. See [durable workflows](durable-workflows.md) for job ownership and
ingress.

## The pin

| Item | Value |
| --- | --- |
| Crate | `dbos` 0.7.0 (MIT), the official native Rust SDK |
| Database driver | SQLx 0.9 with ring rustls, the same build as the workspace |
| PostgreSQL | the pinned `navigator/postgres` image ([PostgreSQL compatibility](postgres-compatibility.md)) |
| Missing from 0.7.0 | a transactional step |

## Upgrading the deployed DBOS schema

The first 0.7 executor migrates the `dbos` schema on launch. The 0.7 migrations only add columns, indexes, a table, and
replaced functions, and a 0.6 executor accepts a schema migrated ahead of it, so a rolling deployment needs no writer
freeze. Navigator never suspends a workflow, so no row reaches the `SUSPENDED` state that 0.6 does not know. Use a
forward fix after migration. Redeploying a release built with 0.6 cannot roll back the schema.

## Where DBOS state lives

- **Database:** the configured application database on `navigator-postgres`. Fresh native tiers use the database
  recorded in their creation intent; their DBOS connection targets that same database.
- **Schema:** `dbos`. The SDK creates and migrates its own tables there on launch (`Config.migrate`).
- **Login:** `navigator_dbos`, owning only the `dbos` schema. It has no rights on `public`. Application logins have no
  rights on `dbos`. It also holds `CREATE` on the database: the SDK runs `CREATE SCHEMA IF NOT EXISTS dbos` on every
  launch, and PostgreSQL checks that right before it checks whether the schema exists.
- **Who may write it:** only the SDK. Operators read it to debug and never edit its rows by hand.

The roles Job converges the login once its Secret exists ([PostgreSQL on Kubernetes](postgres-kubernetes.md)).

## The gap between an effect and its checkpoint

A DBOS step runs its body and then commits a checkpoint row. These are two commits. A crash between them means recovery
runs the body again. Every step is therefore **at least once**.

The rule that closes the gap:

1. Every step with an effect derives an [Effect Key](glossary/effect-key.md) from its position:
   `{workflow_id}/{step_id}`. Both are deterministic on replay. `workflows::dbos_engine::effect_key()` returns it inside
   a step.
2. **A PostgreSQL write** stores the effect key in a unique column, in the same transaction as the write. Use
   `INSERT … ON CONFLICT (effect_key) DO NOTHING` or an upsert, then read the stored row back so a re-run returns the
   first result.
3. **A provider call that accepts an idempotency key** receives the effect key. 4. **A provider call without one** stays
at least once. Name that in the workflow's docs, and keep the step to the
   single call so the duplicate window is only the crash between the provider's reply and the checkpoint.

`workflows-service/tests/dbos/effects.rs` proves both halves against PostgreSQL. An unkeyed effect repeats after a crash
inside that window. A keyed write lands once.

## Lifecycle in web

The web process starts DBOS and refuses readiness if the executor cannot start. The application drains in-flight HTTP
requests before it stops the embedded executor. The executor samples its system database through its existing pool once
a minute. Both readiness endpoints read that sample. The sampler logs once per outage and once on recovery. The six-hour
Heartbeat continues to prove workflow execution.

Configure `NAVIGATOR_POSTGRES_DBOS_PASSWORD` in the PostgreSQL secrets and apply the `navigator-postgres-dbos` Secret.
The release roles step converges the dedicated login and schema before the web rollout. Give the application and
authorized callers the same `NAVIGATOR_DBOS_INGRESS_TOKEN`. Kubernetes routes internal callers to the web Service on
port 9083.

### Several replicas

Every DBOS host must set `NAVIGATOR_DBOS_EXECUTOR_ID` to a unique value for each concurrently running pod. The web
manifest uses the pod name from Kubernetes. DBOS recovery uses both this identity and the application version: launch
re-enqueues pending runs assigned to this identity and version. A new pod therefore cannot re-enqueue a run a live peer
owns. Slot-keyed workflow ids still make duplicate schedule starts join the same run. The real-PostgreSQL executor tests
prove that a live peer leaves the held run pending and that the matching identity recovers it after shutdown.

The pod name survives a container restart in place, so that restart recovers its own pending runs. If Kubernetes
replaces the pod, the new pod name cannot recover the old identity's runs. To recover workflows with external effects,
operators must preserve the old identity from the pending row and perform a controlled handoff: stop all DBOS replicas,
launch one replica with `NAVIGATOR_DBOS_EXECUTOR_ID` set to the recorded old identity and the same release, wait for its
pending work to finish, then restore pod-name identity and scale the fleet back up. The SDK exposes no stale-executor
discovery or automatic replacement-pod recovery; do not edit DBOS tables. Pending ownership can be inspected read-only
with the deployment's approved database operator access:

```sql
SELECT workflow_uuid, executor_id, application_version
FROM dbos.workflow_status
WHERE application_name = 'navigator-workflows' AND status = 'PENDING'
ORDER BY executor_id, application_version, workflow_uuid;
```

Before a controlled handoff, record the `workflow_uuid` values for the abandoned executor and release as well. After
starting one replica with that identity and release, wait until each recorded workflow is terminal before restoring
pod-name identity or scaling the fleet up.

`workflows-service/tests/dbos/executors.rs` also proves recovery remains isolated by application version. Until
replacement-pod recovery is automated, deployments must account for this operator handoff before treating DBOS as a
fully unattended host for external effects.

The PostgreSQL persistence workflow rehearses replacement-pod recovery in a disposable namespace. It observes the
pending workflow, its application version, its executor identity, and the completed checkpoint. It waits for the first
pod to disappear before the replacement takes that identity. The replacement retrieves the existing workflow. The
rehearsal compares the journal and the synthetic effect receipt after recovery.

## Forgejo repository backup

The web executor runs the Git backup when `NAVIGATOR_DBOS_FORGEJO_BACKUP_ENABLED=true`. The schedule admits one workflow
at 03:00 UTC per day. The DBOS queue serializes captures and a replacement executor resumes the original workflow and
its per-repository checkpoints. The job reconciles open and closed Projects with their Firm's Forgejo inventory. It
records empty, GitHub-only, unprovisioned, unavailable and unexpected sources explicitly.

`hudson ops ship` renders the switch from the deployment record together with
`NAVIGATOR_FORGEJO_ARCHIVE_WRITER_PROVIDER` and `NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_PROVIDER`, the full names of two
Workload Identity Federation providers that each admit `navigator-web` only for their own audience. It projects one
token per provider and mounts an `external_account` credential file for each, with no service-account impersonation.

The job uses the deployment's locked Forgejo archives bucket and separate create-only writer and read-only verifier. It
records fingerprints before upload, reads the exact stored generation, restores the captured Git refs and default branch
and publishes a verified receipt. Its manifest records stable Project and capture IDs, observed capture times and object
generations. Each unsuccessful eligible capture has a reason, including bundles that exceed 64 MiB, source capture
failures, and publication or verification failures. Keep the manifest and receipts under the bucket's private access
controls. Restore from the archived receipt with `hudson ops forgejo restore`.

The hourly coverage workflow checks receipt and bundle generations and posts a private Operations alert for a missed
daily run, inventory gaps or a verified capture older than 26 hours. After a scheduler outage, the newest slot takes a
new capture with its actual observation time. Git LFS payloads, attachments and database state use their corresponding
recovery mechanisms.

## Forgejo membership

When `NAVIGATOR_DBOS_FORGEJO_MEMBERSHIP_ENABLED=true`, `ForgejoMembership` runs at 09:00 UTC with one step per Firm that
has a recorded Forgejo organization. Each step syncs two teams.

- **Owners team.** It adds each active Admin's account, matched by email. It removes an owner whose account email
  belongs to a Person who is no longer an active Admin.
- **Project team.** When the Firm has an approved email domain and a recorded Project team, it adds the account of
  each active Firm member, at any membership, whose primary email is on that domain. It removes a member whose account
  email belongs to a Person who no longer qualifies. Record the team with
  `navigator site firm provision-forgejo <firm-slug> --project-team <team-id>`. The team must be a selected-repository
  read team. Project-team reconciliation keeps its repositories equal to the Firm's open and pitch Projects.

Both teams retain the recorded owner and accounts with no matching Person, such as service identities. A Person counts
as unmatched if their email matches zero or multiple Forgejo accounts. The journal records Firm IDs, logins, and counts.

## ProjectRecovery

The DBOS schedule uses the verified [Project recovery archive](project-recovery-archives.md) accessors. Durable
checkpoints track each Project's preparation and publication.

## InvoiceDebit

An [Invoice Debit](glossary/invoice-debit.md) clears over days, longer than a release or a pod may live, and a pending
run belongs to the executor and release that started it. Its state is therefore the `invoice_debit` row, and the
workflow is a short run every fifteen minutes with one step per clearing debit. A step reads Stripe, records any
payment, and moves the row from `clearing` to `cleared` or `failed` once. A run lost with its pod is made good by the
next slot.

## ProfitDigest

The workflow checkpoints its finance query and Slack delivery separately. The Firm that owns the deployment's reporting
channel can enable its own report in [Firm Integrations](third-party-integrations.md#scheduled-slack-notifications).

## Linear backlog

The Linear backlog digest reads open work and posts to its configured Slack channel.

## Project change notices

Each minute `ProjectChangeSweep` reads the last 30 minutes of Task and Deadline audit rows and starts one
`ProjectChangeNotice` per row, keyed by the row's id, so a change posts to its Project's private channel once. The
journal carries identifiers only; the delivery step reads the change again. See [Firm
Integrations](third-party-integrations.md#firm-owned-integration-credentials).

## Project Calendar membership

DBOS reconciles Project Calendar membership every six hours. Calendar and booking provisioning run on their own cadence
and retain domain-level idempotency.

## Native deployment browser gate

The deployment integration job provisions KIND through `hudson quickstart` and verifies PostgreSQL admission and DBOS
checkpoint replay across a restart. Browser suites exercise the exact built application image.
