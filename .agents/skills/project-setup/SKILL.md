---
name: project-setup
description: Open a Project, generate its canonical repository shell, and set up its Project surfaces.
---

# Set up a Project

Find the term first with `navigator glossary list` and `navigator glossary show "<Term>"` before adding vocabulary. Use
the current `navigator` release. The scaffold embeds canonical files and skills from that release; do not copy them from
another checkout.

## Open and scaffold a new Project

From an empty destination, run:

```bash
navigator project scaffold --dir <directory> [--host <host>]
```

The command asks for the Project name and code, client contact, Entity or client jurisdiction, then conflict
attestation. It uses the saved Navigator login as the lawyer DRI. Confirm the client and Entity details before
attesting. A code already in use is refused. For an individual client without an existing Entity, give the client's home
jurisdiction; Navigator validates it and creates a Human Entity there. Existing contacts and Entities are reused.

The command opens the Project through the authenticated deployment API, creates a missing client contact when needed,
and writes the canonical `navigator.yaml`, `AGENTS.md`, workflows, `CODEOWNERS`, and synced skills from this CLI
release. It initializes Git and runs the generated-project gate. It does not create application or notation-template
content. Cancel before answering yes to the conflict attestation to leave the Project and destination unwritten.

## Set up the Project surfaces

After the Project is open, run:

```bash
navigator project setup <code>
```

The caller needs the Project's assigned lawyer DRI authorization and a saved Navigator login. The command reconciles the
Drive, repository, Slack, Notion, and calendar surfaces and reports each resource separately. Re-running setup converges
after partial failures. A Project repository commits only source, so there is no Portal publisher to provision.

The `calendar` resource is the Project's shared Google Calendar on the Firm's Workspace, named for the Project code.
Setup creates it when none is recorded and records its id on the Project. Membership sync quietly grants eligible
firm-side participants reader access and verifies their calendar list entry. Record the id in `navigator.yaml` with
`navigator project set --from-live` (or `--calendar <id>`). When the Project closes, the calendar becomes read-only for
its participants and the booking link is cleared.

## Client booking link

The Calendar API cannot create appointment schedules, so the client booking link is one manual step per Project:

1. In Google Calendar on the web, create an appointment schedule for the lawyer, and choose the Project calendar as the
   calendar bookings are saved to. Select the shared calendar for conflict checks when the schedule supports it.
2. Copy the schedule's booking page address.
3. Record it: `navigator project set --booking-url <address>`.

The matter page shows the link to the client as "Book a time". Clear it with `--booking-url ""`.

A repository adopts the synced skills by updating its gate to a release that includes them. The gate requires synced
skill files to match that release byte-for-byte.

## Matter folders

`navigator project sync` gives every Project checkout the same Git-ignored `documents/` tree, even when a folder is
empty:

| Folder | Holds | Default for `kind` |
| --- | --- | --- |
| `Client Production/` | What the client supplied | `exhibit` |
| `Correspondence (Served)/` | Letters served or received | `letter` |
| `Discovery (Served)/` | Discovery served or received | none: set `folder:` |
| `Docket Filings/` | Court paper and docket ingest | `pleading`, `filing` |
| `Court Rules/` | Local rules and standing orders | none |
| `Engagement/` | The letters that open and close the engagement | `onboarding`, `offboarding` |
| `Work Product/` | Drafts, research, everything else | every other kind |

`Work Product/` holds seven fixed subfolders, each suffixed so it never collides with a served twin: `Client Calls (Work
Product)/` (`transcript`), `Correspondence (Work Product)/` (letters drafted, not served), `Discovery (Work Product)/`
(discovery in preparation, with `Evidence Summaries/`), `Motions (Work Product)/` (`filing` with its folder recorded),
`Pleadings (Work Product)/` (with `Answer/`), `Research (Work Product)/` (`memo`), and `Stipulations (Work Product)/`
(`stipulation`). Give each motion its own subfolder.

Git tracks only the pointers under `blobs/`. To file a document, drop it into its matter folder and run `navigator
project sync`, or run `navigator site document upload --folder "<Folder>"`. A `Work Product` subfolder's name is its
whole path below `documents/`, such as `"Work Product/Research (Work Product)"`. `invoices/`, `cases/`, and `rules/`
stay beside the matter folders.

Name the engagement letter in `navigator.yaml` once its signed copy is filed, and the closing letter when there is one:

```yaml
project:
  engagement: blobs/Engagement/2026.12.04_engagement-letter_signed.pdf.yaml
  offboarding: blobs/Engagement/2026.12.20_closing-letter_signed.pdf.yaml
```

A checkout without the matter folders moves into them on the next `navigator project sync`, or with `navigator project
repository migrate-documents`. One holding a bare `Discovery/` folder refiles with `navigator project repository
migrate-folders`. Neither move changes a pointer's checksum or asset id.

## Verify

Run the read-only Project checks from the repository root:

```bash
navigator project doctor --project <code>
navigator project gate
```

`doctor` checks the local machine and Project coordinates. `gate` validates repository structure and generated files. A
Project code is unique within its Firm. Change it with `navigator project rename`, which records the DevOps follow-up
for Forgejo, the Project Folder, and the storage prefixes. Do not rename the repository or manifest independently of
that follow-up.

Follow the **People and Entities in matter work** section of the Project's root `AGENTS.md` when matter work identifies
a new Person or Entity.
