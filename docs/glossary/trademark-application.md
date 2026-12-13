---
title: "Trademark Application"
description: "A Trademark Application is the YAML file a Project keeps for one United States trademark."
---

A Trademark Application is one YAML file at `trademarks/<slug>.yaml` in a [Project](project.md) checkout. It names the
mark and how it is drawn (`standard_characters` or `special_form`), the owner with its entity type and jurisdiction, and
each Nice class with its filing basis, identification wording, and evidence of use. A `use_in_commerce` (Section 1(a))
class carries both first-use dates and at least one specimen; an `intent_to_use` (Section 1(b)) class carries neither.
Each specimen names its [Pointer](pointer.md) under `blobs/`, and each web or app-store specimen records its URL and
access date. An optional `license` names the [Pointer](pointer.md) to the related-company or written-license evidence
that shows the owner controls a seller who is not the owner. An optional `signer` names who signs the verified
statement, and an optional `filed` block holds the USPTO serial number, registration number, dates, and status.

`navigator project trademark check <path>` applies the offline rules, each with a stable `TM` code, classifies each
identification against the machine's ID Manual copy as `exact`, `fill_in`, or `free_form`, and quotes the USPTO fees per
class, with any Firm fee on separate lines, and exits non-zero when any finding is an error. With a Firm fee it also
prints the `navigator project invoice create` command that drafts the matching invoice lines, for the lawyer to review
and run.

`navigator project trademark sheet <path>` prints the Trademark Center input sheet: every field to enter, screen by
screen in entry order, ending at the signature screen, where the signatory signs and the lawyer pays and submits.
`--json` prints the same fields as an ordered list. The sheet refuses an application `check` fails. The verb `navigator
project trademark parse-tsdr <file.xml>` reads a saved TSDR WIPO ST.96 record into the same shape, and `navigator
project trademark id-search <words>` searches the dated ID Manual copy. The rules and parsers live in
[`model::trademark`](../../model/src/trademark/mod.rs).

`navigator project trademark file <path>` files the application as a [Trademark Filing Run](trademark-filing-run.md).

The file is matter source, not a filing: the application itself is filed with the USPTO, and the specimen bytes stay in
Navigator-managed storage behind Pointers.

The quote prices the application as it would be filed now: the base fee per class, the free-form surcharge for each
`free_form` class, the long-wording surcharge, and the insufficient-information surcharge on every class while a
required element is missing. Free-form wording is a warning. Before checking a Trademark Application, download the
entire [USPTO ID Manual](https://idm-tmng.uspto.gov/) as CSV with the Term ID, Class, Description, and Status columns.
`navigator project trademark id-refresh --from <export.csv> --version-date <date>` loads the dated copy. The check
prints its date and verifies any `id_manual` Term ID against the class and wording. Statuses M and X remain acceptable,
and the check reports them for review. Status D identifies deleted wording.

`navigator project trademark import <path> --serial <n>` reads the filed application's TSDR record with the Firm's TSDR
API key from `USPTO_TSDR_API_KEY`; `--xml <file>` reads a record saved earlier. It stages the record as an internal
document under `documents/Work Product/Trademarks/`, for `navigator project sync` to upload and point to, and folds the
owner, classes, and filed record into the application: TSDR wins for what it reports, and the file keeps specimens, ID
Manual references, the license, and the signer. It queues each Deadline the record calls for on the Project's court-date
review queue as a calendar-day proposal: the first-examination check, the office action response, the opposition period,
the Statement of Use, and the Section 8 and Section 8 and 9 windows. The `filed` block records each queued replay key,
so importing the same record again changes nothing. `navigator project trademark wording <dir>` lists the identification
wording of every registered application under a directory, such as a Firm Workspace, for a new application to reuse.
