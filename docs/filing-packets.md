# Filing packets

How a lawyer checks, promotes, and serves a [Filing Packet](glossary/filing-packet.md). The glossary entry defines the
two manifests; this page holds their formats and the commands that read them.

## Check the revision manifest

The revision manifest lists [Document Revisions](glossary/revision.md) in filing order. Each item names its intended
source revision. After [Lawyer Review](glossary/lawyer-review.md), record the exact source and PDF revision the lawyer
reviewed in the item's `review` block. Leave that block absent for items awaiting review. Keep the manifest and its
report in the private matter workspace.

```yaml
items:
  - source_revision: 00000000-0000-7000-8000-000000000001
    review:
      source_revision: 00000000-0000-7000-8000-000000000001
      pdf_revision: 00000000-0000-7000-8000-000000000002
  - source_revision: 00000000-0000-7000-8000-000000000003
```

Get the revision IDs from `navigator site document log`. Immediately before handoff, run:

```bash
navigator site document filing-packet-check --project <code> --manifest <path>
```

The report shows each item's current source revision and readiness. The command returns 1 if any item needs attention
and 2 if the check cannot run.

## The Court Paper Folder manifest

`packet.yaml` sits beside a [Court Paper Folder](glossary/court-paper-folder.md)'s subfolders, under the Git-ignored
`documents/`. `project sync` and `project gate` treat it, and the `packet.html` page beside it, as working state rather
than documents.

```yaml
court: wa-clark-superior
case_number: ""
dates:
  hearing: 2027-01-15
recipients:
  - name: Opposing Counsel
    role: opposing_counsel
    counsel_for: Respondent
    method: e_service
    address: counsel@example.com
declarant:
  name: Pat Sample
  business_address: 300 Sample Road, Sampleton
  executed_at: Sampleton, Washington
```

- `navigator project sync --pull` downloads newer live revisions only. It never uploads, deletes, or refiles; it keeps
  local edits; it moves each replaced local copy to `documents/.replaced/<stamp>/` and prints what changed.
- `navigator project packet check` runs the e-filing preflight over every PDF in `Pre-Filing/` and `File-Ready/` under
  the court profile, a county filing skill's checklist as data. An open finding fails. A blank the next step fills, such
  as an unassigned case number in `Pre-Filing/`, is reported as expected.
- `navigator project packet promote` stamps the case number and dates into each `Pre-Filing/` paper's Word source,
  renders it with LibreOffice, strips the PDF's metadata, and writes it to `File-Ready/` only when the check is clean.
- `navigator project packet serve` prints the recipient-by-paper matrix, flags a recipient listed at two addresses,
  composes the declaration of service, and, after service, records each delivery as a [Service](glossary/service.md).
  The service date comes from `--served-on` and stays blank in an undated dry run. The declarant fills the signing date
  at signing.
- `navigator project packet view` writes `packet.html`: the papers by stage with pages, signature, and open blanks; the
  selected PDF; and a Serve tab with the matrix.

Court profiles live in [`courts.yaml`](../cli/src/projects/packet/courts.yaml); stamping is
[`word::stamp`](../word/src/stamp.rs).

## Clark County initial filings

Add `new_case` to a private `wa-clark-superior` packet. List initial papers by their filename titles and name the subset
each recipient needs for initial process. Within that subset, `recipients[].papers` narrows an individual recipient's
packet. Give each recipient a capacity in `role`. Name the hearing notice in `hearing_notice` when required.

```yaml
court: wa-clark-superior
new_case:
  cover_sheet: Drafts/cover.pdf
  initiating_paper: Pre-Filing/2030.06.03_petition.pdf
  confidential_information_required: true
  confidential_information: Drafts/confidential-information.pdf
  initial_papers: [cover, petition, summons, notice-of-hearing]
  service_papers: [petition, summons, notice-of-hearing]
  hearing_notice: notice-of-hearing
```

1. Run `navigator project packet clark intake <folder> --to <clerk-mailbox>` with the mailbox in the
   [Clerk's current instructions](https://clark.wa.gov/clerk/electronic-filing-superior-court). Review the draft and
   attachments before the registered filer sends it. Record the saved sent message in `intake_email`, the Receipt
   Document ID in `fee_receipt`, and the Clerk's notice in `cause_number_notice`. Run `packet promote` with the assigned
   `--case-number` to regenerate the numbered captions.
2. Keep each submitted copy and clerk reply in the private matter workspace. After upload, use
   `packet clark record <folder> <saved-email.eml> --submitted <relative-pdf> --submitted-asset <asset-id>` for each
   reply. Add `--rejected` for an explicit rejection or `--returned <relative-pdf> --filed-on YYYY-MM-DD` for the
   matching accepted attachment. Use a new submitted revision for a correction. The command links the returned Asset to
   the submitted revision in an [E-Filing Transaction](glossary/e-filing-transaction.md). Keep the original files
   available for review. `packet clark status <folder>` shows the open papers and their receipt history.
3. Run `packet clark review <folder> <receipt> --page <page>` and open the generated local page to compare the two PDFs.
   For a hearing notice, give the date and time visible on the returned copy in `--hearing` with a UTC offset. Once
   counsel inspects the actual signature page, repeat the command with `--counsel <reviewer>`, `--reviewed-sha256
   <digest>`, and `--signed` or `--unsigned`. Each decision applies to that returned PDF.
4. Run `packet serve <folder> --dry-run` for the per-recipient matrix, with optional
   `--out <folder>/.clark-filing/service` to assemble copies into recipient folders. After the server reports delivery,
   use `navigator project service add --document <returned-asset-id>` with the actual recipient, method and date. File
   the server's proof. Status reads existing Service records against the approved returned Assets.

In `new_case.hearings`, record the requested time and request evidence separately from court confirmation. Add a
replacement entry with its continuance evidence and keep the prior confirmed entry. Store `emergency_presentation` and
`waiver` as separate evidence references. Each dependent deadline names its owner, trigger, authority and Pacific due
date.

```yaml
hearings:
  - requested: 2030-07-10T09:00:00-07:00
    request: saved-request
    confirmation:
      at: 2030-07-10T09:00:00-07:00
      evidence: filed-confirmation
    deadlines:
      - task: Serve initial process
        owner: Assigned lawyer
        trigger: Confirmed setting
        authority: Filed rule
        due_pacific: 2030-06-26
```

Prepare the cited proposal file described in [Review court dates](deadline-proposals.md), then run `packet clark
queue-dates <folder> --file <proposals.json>`. Include `target_deadline_id` on amendments so the operative date remains
in effect until counsel confirms the revision.

## Release a service proof for signature

Reuse a valid signed vendor affidavit. When the actual declarant needs to sign, prepare an unsent DocuSign draft with
the reviewed PDF and fields.

```bash
navigator project envelope prepare-pdf <project> <proof.pdf> \
  --sign <declarant-email=page,x,y> --field-spec <reviewed-fields.yaml> --filing --service-proof
navigator project envelope approve-service-proof <project> <envelope-id> --review-digest <review-digest>
navigator project envelope status <project> --envelope-id <envelope-id>
```

The reviewing lawyer approves the PDF, declarant and fields identified by the review digest. DBOS locks the provider
draft for editing, compares the PDF and signer fields, and records approval before dispatch. The Firm connection needs
DocuSign envelope-locking permission. A changed draft needs a new review. If the send outcome is uncertain, reconcile
the saved envelope with DocuSign before any further action.

The Project’s Documents tab, the CLI status and Firm MCP `project_status` show the same saved status. Once DocuSign
completion files the signed proof and Certificate of Completion, Navigator creates one **File signed proof of service**
Task linked to those Documents and the envelope. The reviewing lawyer gets the Task if they are a Project lawyer DRI.
Otherwise it goes to the eligible lawyer DRI with the earliest Project participation. With no eligible DRI, it stays
unassigned for the Firm to assign. Counsel sets the due date from the court record, uses the court's filing channel, and
keeps the Task open through acceptance.
