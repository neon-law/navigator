---
name: efiling-systems
description: >
  The e-filing systems Navigator's court-filing skills name, how a lawyer opens an account on each, whether each serves,
  and how to find every court on one system, vendor, or county with `navigator skill list`. Also the pleading frames a
  court's papers print on. Use when a matter lands in a court the Firm has not filed in, when deciding which account to
  open, when a Deadline or Task needs its `--efiling-system`, or when asked "which courts use Tyler", "can we e-file in
  <county>", or "what paper does this court want".
metadata:
  kind: filing-guide
---

# E-filing systems, accounts, and pleading paper

Every court-filing skill carries a `metadata:` block that `navigator validate` checks under `S107`. The values come from
closed lists in `rules/src/court_filing.rs`, so a search finds every court that shares one:

```bash
navigator skill list --vendor tyler
navigator skill list --efiling-system efilewa --metadata efiling-mandatory=attorneys
navigator skill list --jurisdiction NV --json
```

| Key | Meaning |
| --- | --- |
| `kind` | `court-filing` for one court; `filing-guide` for shared steps. |
| `jurisdiction`, `county`, `court` | Where the paper goes. `county` is absent for a federal or statewide tribunal. |
| `efiling-system` | The route below; `none` is paper, `unknown` is not yet confirmed from the court's own page. |
| `vendor` | Who built the system a filer signs in to. |
| `efiling-mandatory` | `attorneys`, `optional`, `none`, or `unknown`. |
| `pleading-paper` | The frame `pdf::pleading` renders for this court. |

An `unknown` value is a task: confirm it from the court's own page, then update the card and its metadata together.

## Accounts

The signing lawyer opens and holds every account. The agent never registers, signs in, types a password, or pays. It
drafts the registration form or email for the lawyer and records the open account in the Firm's companion skill, never
here. Once a court confirms the account, the lawyer records the account identifier — never its password — in the Firm's
own records, so the next matter does not register again. Open the account when a matter lands, not on the filing day:
several take weeks.

Each entry reads: system (vendor), how the lawyer opens the account, whether the system serves, and the skill to read.

- **`cm-ecf`** (`us-courts`): an individual PACER account, then a filing-access request to that court through PACER.
  Shared logins are barred. Serves registered users by NEF. `delaware-bankruptcy-ecf`,
  `northern-district-california-ecf`.
- **`california-efsp`** (`tyler`, `journal-technologies`): an account with one provider from the court's own approved
  list. Which provider the Firm uses is a Firm fact. Serves through the provider. `california-court-filing`.
- **`journal-technologies`** (`journal-technologies`): the Journal Technologies provider account. Read the transaction
  disposition under **My EFSP Filings** when the status email only gives an identifier. `los-angeles-superior-efiling`.
- **`efilenv`** (`tyler`): the lawyer's own Odyssey eFileNV account with a saved Payment Account. Serves with File and
  Serve. `clark-county-nv-efiling`.
- **`eflex`** (`tybera`): each court's own eFlex site. Washoe takes a user agreement and Request an Account, up to 3
  business days, with no firm accounts. Serves registered users. `washoe-county-nv-efiling`.
- **`efiletexas`** (`tyler`): an account with an approved eFileTexas service provider. E-service is mandatory.
  `harris-county-tx-efiling`.
- **`efilewa`** (`tyler`): free eFileWA registration, after Tyler's training where the county requires it. Serves where
  the county says so. `washington-superior-court-efiling`.
- **`truefiling`** (`imagesoft`): TrueFiling self-registration; Benton's opening steps are unconfirmed. Does not serve.
  `benton-county-wa-efiling`.
- **`serv-u`** (`solarwinds`): a form emailed to the Clerk, 4-6 weeks, then test filings. Does not serve.
  `clark-county-wa-efiling`.
- **`king-county-script`** (`court`): the King County Clerk's portal registration. E-service is mandatory.
  `king-county-wa-efiling`.
- **`nyscef`** (`nys-ucs`): a NYSCEF account from the NYSCEF home page. Serves consenting or mandated users.
  `new-york-court-filing`.
- **`court-portal`** (`court`, `other`) and **`email`**: the county card names the page or address.

Before a deadline, confirm the published processing time, how approval arrives, any registration or filing fees and
accepted payment methods, and the local paper-filing exceptions. Verify activation with the provider or clerk if no
approval message is published. Use paper only where a rule or the clerk permits it for the case and document.

### Federal CM/ECF

Start with [PACER's attorney filer registration][pacer-filer] and the target court's admissions and e-filing page. Each
attorney uses an individual PACER account. For NextGen courts, open **Manage My Account**, then **Maintenance**, then
**Attorney Admissions/E-File Registration**, and select the court and applicable request. For a CurrentGen court, apply
directly through that court. Admission, pro hac vice procedures, filing access, and time to approval depend on the
court. Wait for the court's approval email before attempting to file. PACER account registration is free. Court
admission or filing fees and [PACER records fees][pacer-fees] are separate. Confirm the court's payment instructions and
any paper or emergency procedure before a deadline.

[pacer-filer]: <https://pacer.uscourts.gov/register-account/attorney-filers-cmecf>
[pacer-fees]: <https://pacer.uscourts.gov/pacer-pricing-how-fees-work>

## Pleading paper

`pleading-paper` names a `pdf::pleading::Variant`. Navigator picks the same frame from a matter's `jurisdiction` and
`court` when it renders a Notation, and a template may override it with `pleading_frame:`.

- **`numbered_rail_trial`**: California and Nevada trial courts, and the default. A 28-line numbered rail with the
  counsel block on lines 1-7 (CRC 2.108; EDCR 7.20).
- **`washington_superior`**: Washington superior courts. GR 14(a): a 3 in. top margin on the first page, 1 in.
  elsewhere.
- **`washington_limited`**: Washington district and municipal courts, and agencies. GR 14 margins, with the counsel
  block below the first-page clear space.
- **`no_rail_trial`**: New York and federal courts. No numbered rail.
- **`appellate`**: appellate briefs. No rail, double leading.

A county's local rule can add to the frame: read the card's `Court paper rules` section before filing.

## Deadlines and Tasks

When a Deadline or Task tracks a filing, record its route with `--efiling-system`, the court's code for the paper with
`--filing-code` (a Notation's `document_code`), and the card with `--court-skill`. See `deadline` and the Task glossary
entry.
