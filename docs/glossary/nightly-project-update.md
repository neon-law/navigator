---
title: "Nightly Project Update"
description: >-
  A weeknight parent DAG that runs tagged membership, Slack, repository, and calendar DAGs for each Project.
---

The weeknight routine cleanup of every [Project](project.md) in a [Deployment Environment](deployment-environment.md).
Kubernetes starts `NightlyProjectUpdate` at **03:33 UTC Tuesday through Saturday**, which is Monday through Friday
nights in New York. The UTC date is the run key. The DBOS parent journals the roster and runs a DAG of DAGs with one
child DAG per applicable Project and tag. A blocked provider or failed child is counted per Project and tag, and the
pass continues with the others.

Code: `workflows_service::nightly_project_update::Tag`, `workflows_service::dbos_nightly_project_update::register`,
`workflows_service::nightly_project_update::membership::reconcile_project`.

A closed or archived Project is not updated: it gets no new channel, invitation, canvas, notice, or repository, and
`membership` archives its recorded internal channel instead. Directory emails, Slack identities, and Project content
stay inside the journaled steps that use them.

## Tags

The tag set is closed. Adding a tag is a glossary change in the same PR as the child DAG. The responsibilities below
include work not yet implemented.

- `membership` (`NightlyProjectUpdateMembership`) — create or adopt the **internal** Slack channel
  (`navigator-<code>`, or `staging-<code>` on a simulated deployment) with the owning Firm's Slack bot; invite the
  Lawyer [DRI](directly-responsible-individual-dri.md) and the other Firm-side participants, and remove members the
  Project no longer names. A participant who keeps demo matters out (`person.simulated_matters_hidden`) is not a member
  on a simulated-matters deployment. Removal waits until every assigned email resolves in Slack, so a lookup gap never
  empties a channel.
- `slack` — update the private Project channel's **Navigator Project** Canvas. Post a notice when an open Task is due
  today or within seven days. The notice lists the latest repository commit, open Deadlines ready to share, and the next
  week's calendar events.
- `repository` — create or adopt the private repository on the Firm's Forgejo, reconcile its [Repository
  Governance](repository-governance.md), and open an update pull request when its `navigator.yaml` `version:` pin is
  stale. It records the pin it reads as the Project's [Navigator
  version](../project-repositories.md#the-navigator-version-a-project-uses). Nothing is pushed to `main`, and
  participation is never copied onto the forge.
- `calendar` — create or adopt the Firm's private [Project Calendar](project-calendar.md), mirror its stored
  [Deadlines](deadline.md), and reconcile access and event titles against current assignments, under the same Project
  write lock as the on-demand mirror. A failed child does not stop the Slack notice.

The customer Slack channel (`project.external_slack_channel_url`) is a different handle. No tag writes it.

Diagrams, the notice's contents, and the repository pull request are in [Scheduled
jobs](../cronjobs.md#nightly-project-update).
