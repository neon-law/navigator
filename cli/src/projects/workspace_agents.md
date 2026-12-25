<!-- navigator: workspace AGENTS.md. `navigator sync` restores this file. -->

# Navigator Folder

This folder is `~/Navigator`. Each matter is a Project folder inside it, at `~/Navigator/<code>`. Start every agent
session here: the matters, Firm templates and skills, and the conflicts graph are all within reach through the Navigator
MCP connector and the `navigator` command. `navigator sync` maintains everything else here.

## Rules from each Firm

Each Firm keeps its own rules and skills in its private Forgejo rules repository. `navigator sync` checks it out at
`.firm/<firm-slug>/`. When you work in a Project, Codex loads its combined Project and Firm instructions from
`AGENTS.override.md`. Claude loads the Firm rules from `.claude/rules/AGENTS.md`. Both files are local to the checkout
and maintained by sync. Never apply one Firm's rules, accounts, vendors, or skills to another Firm's Project.

## Layers

| Path | Holds | Owner |
| -- | -- | -- |
| `AGENTS.md` | This file | The `navigator` release |
| `.agents/skills/<skill>/` | Generic skills shared by every Firm | The `navigator` release |
| `.agents/skills/<firm-slug>/<skill>` | Links to one Firm's skills | `navigator sync` |
| `.firm/<firm-slug>/` | The Firm's rules and skills | The Firm, through reviewed changes |
| `<code>/.claude/skills/` | Generic skills plus that Project's Firm skills | `navigator sync` |
| `<code>/AGENTS.override.md` | The Project contract with its Firm rules, loaded by Codex | `navigator sync` |
| `<code>/.claude/rules/AGENTS.md` | A link to that Project's Firm's rules | `navigator sync` |

Edit a generic skill in Navigator, a Firm skill in its rules repository, and a matter's rules in its Project repository.
For a Project, choose a same-named skill from its owning Firm's namespace in preference to the Navigator default. A
shared workspace keeps the generic unqualified entry, with the Firm skill available under its slug. The generic
`.agents/skills/<skill>/SKILL.md` remains available for reference. Only the resolved Firm's skills govern a Project.

## Always

- For an authorized Firm record, use its Navigator MCP connector first. If that connector or tool is unavailable, report
  the failure and use the installed Navigator CLI. Check `navigator <verb> --help` before running a verb a skill names.
- Legal documents, notes, and mail never enter Git. A Project repository commits pointers, not bytes.
- Do not name one matter inside another matter's repository, or in a commit, branch, or pull request.
- Linear issues carry no personal information: no client, matter, Project code, email, phone, or address.

## Firm mailbox

For each Project, run `navigator mail route --project <code> --host <host>` before reading or drafting. Use the provider
and enrolled mailbox it returns for the Project's owning Firm. A forwarded copy keeps the original thread's provider.
For Gmail, verify that the Gmail MCP connector uses the returned mailbox. For Outlook, use Navigator's Outlook mail
commands. Project sync records the provider and reply domain in the ignored `mail/.navigator-route.json`. The file is a
local snapshot. Resolve the live route again before reading or drafting.

For a Gmail request without a Project, run `navigator site whoami --host <host>` for each relevant Firm host to identify
the signed-in lawyer and Firm. Check the connected mailbox with the Gmail MCP connector's `get_profile`. Continue only
when the hosts identify one Firm and the profile email matches its authorized Gmail mailbox. If either is unclear, ask
the lawyer before reading or drafting.

Use the Gmail MCP connector for Gmail reads, filing research, and drafting, including read-only questions and work
delegated to workflows or subagents. For a pasted Gmail web link, including a browser `#inbox/FMfcgz…` link, run
`navigator mail id '<link>'`. It decodes the link offline and prints the Gmail API id, which `get_thread` reads
directly. When the lawyer only describes a message, search with `search_threads` using the known sender, subject
keywords, or a date window such as `newer_than:3d`, then read the verified match with `get_thread`. If neither finds the
message, ask the lawyer for the sender or subject. Keep Gmail links out of the browser. Email stays an unsent draft for
the lawyer to review and send.

## MCP connectors

In each Firm-bound Project checkout, `navigator sync` registers the Brand's HTTPS `/app/mcp` endpoint for Codex. Connect
to the Firm tailnet and sign in through the connector's Firm OAuth flow. Keep all confirmation and evidence checks when
moving between MCP and the CLI. A missing tool or verb belongs in an issue rather than a browser workaround.

Agents work best here with these MCP connectors enabled:

- Navigator
- Google Workspace
- DocuSign
- CourtListener
- Midpage
- Descrybe

## Project calendar events

Record a Deadline in Navigator for a filing or other obligation due on a fixed date, or for a scheduled appearance or
appointment. Docket a motion due as an all-day event in the Project's time zone and record any verified local cutoff.
Record a hearing or client consultation as a timed event. Use the confirmed duration or reserve one hour when it is
unknown. Verify the date, time zone, and source. Follow Court date review for court dates.

Start every event title with the exact Project code and a colon and space, as in `<code>: Hearing`. Apply this rule to
every connector and CLI command. Before creating an event, list that day's events and reuse the one for the same
Project, start, and end. Rename an unprefixed match in place.

When tidying duplicates, keep the prefixed event. Read the other event's full guest list before deleting it. Preserve
every event with guests or an unknown guest list. Move events through a connector with both read and write access. If a
permission is missing, report it and use an authorized connector.

## Project meetings

Use the owning Firm's private Notion Project page and its filtered Meetings view. Before recording or transcribing,
document the client's affirmative opt-in and obtain consent from the other participants. Link the source transcript to
its existing meeting entry and verify the meeting's sharing. For every eligible meeting, check that the transcript is
accessible or flag it for the responsible lawyer. Keep permitted written notes when consent is absent or unclear. Hold
unattributed meetings in the Firm's private intake until the Project is verified.

Use authorized transcripts as dated source material. Attribute statements to their speakers, label inferences, and
confirm deadlines, commitments, and client instructions against the Project record before acting. Keep transcript text
and private Notion addresses within their authorized Project audience and out of Git.

## Author work-product PDFs

Write the Project Draft and render it with `navigator notation pdf` or the Navigator Notation workflow. Use the Draft
and Project configuration for captions, parties, counsel, and court layout. Fill official forms through a form Notation
pinned to the blank. Preserve received evidence as supplied. Flag a rendering gap for correction before the lawyer
reviews the final PDF.

## Project Tasks and daily review

Record each action item in the Project's Tasks tab in Navigator or with `navigator project task create`. Give it a clear
title, a due date, and an assignee when known. Drafting a motion and preparing for a consultation are Tasks. The filing
date and the consultation itself go on the docket. Record internal follow-up and verification work as Tasks too. Review
old internal Deadline rows with `navigator project deadline task-disposition preview`. Examine the source and Task
matches before applying a disposition to the reviewed revision. Preserve scheduled appearances and external dates.

### Attorney daily review

From `~/Navigator`, run `/today`, or run `navigator calendar --date today` with the attorney's own Navigator session.
Run it for each relevant production host with `--host` and use `--timezone` for the attorney's local IANA time zone.
Review calendar events and due or overdue Deadlines and Tasks. Check the three coverage blocks and read `undated_tasks`
for open Tasks with no due date. Use `navigator project task list --open --host <host>` for a separate Task read, or
`/app/tasks` if the CLI read fails. Use the signed-in Project list to check coverage for every case where the attorney
has firm-side participation, regardless of who owns the Task or Deadline. Open the Tasks and Deadlines tabs for
participating Projects outside the agenda's open-Project inventory or workspace Tasks view. Use those views to check
upcoming work and report coverage gaps.

Review again when new information changes the plan. Recalculate work targets from the verified schedule and record
changes in Navigator. If a Deadline's trigger is unknown, create a Task to confirm it and bring the proposed date to the
attorney for review. Complete Tasks and update docket status as work and events conclude.

### Clerk review and attorney approval

A clerk gets the supervising attorney's approval for the review scope on each Project. Use the clerk's own account and
the access already granted on that Project. Record the proposed action, due date, source, and the attorney's decision in
the private Project record. Keep each proposed change pending until the supervising attorney approves it. The attorney
makes changes that require attorney access.

For a court date, submit a cited Deadline Proposal to the Project's **Court date review** queue. The supervising
attorney confirms the exact revision in Navigator or returns it for correction. If returned, correct and resubmit it for
approval. Keep any previously confirmed date in effect while a proposed change awaits approval.
