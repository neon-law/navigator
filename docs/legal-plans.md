# Legal plans

A [Legal Plan](glossary/legal-plan.md) is a prepaid legal-services program that refers its members to the Firm and pays
the Firm for covered work. A plan is metadata the Firm holds about one payor, and a plan matter is an ordinary
[Project](glossary/project.md) linked to that metadata.

Both halves live in the deployment's database, never in this repository:

- **The Firm's plan row** (`legal_plan`) records where the Firm logs in, who answers provider questions, and the
  response window and any agreed completion term. What the plan pays per benefit is its [Plan Fee
  Schedule](glossary/plan-fee-schedule.md).
- **The Project's plan columns** name that row and carry the plan's own identifiers for the matter. The most important
  is the [Plan Case Number](glossary/plan-case-number.md), which every plan email and claim cites. A Project with these
  columns unset is a matter no plan referred.

The default response is due at the same UTC time on the next weekday. Record a carrier-specific response window only
when one applies. Leave the completion term empty unless the Firm has agreed to one.

The application DBOS host runs `LegalPlanRetainers` daily at 00:00 UTC and catches up after a restart. It checks the
installation Firm’s open Projects with a Legal Plan or Plan Case Number against verified execution and existing
signature requests. For a matter with one published Project engagement template and an identified client, it opens the
questionnaire. Once the reviewed PDF is ready, it prepares the envelope for the lawyer. The daily result identifies
matters needing a client, a draft, or review. The lawyer reviews the document, recipients and signing fields before
sending through Navigator.

## The provider portals

These are the panels the Firm works, from each provider's public attorney pages. The Firm's own row holds its login and
account details; this table holds only what anyone can read on the provider's site.

| Plan | Where the Firm logs in | Plan Case Number | Provider support |
| -- | -- | -- | -- |
| ARAG | [araglegal.com/account](https://www.araglegal.com/account) | CaseAssist, `NNNNNNN-NNN` | 866-272-4529 |
| LegalEASE | LAMP, from each case-review email | Member case or Case ID | 866-208-5143, option 2 |

**ARAG.** The [attorney page](https://www.araglegal.com/attorneys) leads to the portal. There the Firm answers case
requests, accepts a case by entering its CaseAssist number, and files claims: Get Paid, search the CaseAssist number,
then submit. A claim is usually filed when the matter completes.

**LegalEASE.** The [provider page](https://www.legaleaseplan.com/provider-info) lists the desks. Case reviews arrive by
email with LAMP links; [LegalCORNER](https://legalcorner.legaleaseplan.com/) is the attorney directory. Claims go to
claims@legaleaseplan.com with the subject `Claim Submission <case number>`. Ask claimshelpdesk@legaleaseplan.com about
claim status, and ask providersupport@legaleaseplan.com before working hours the plan has not approved.

### Sign in to a provider portal

Both providers use one sign-in command. Enroll once per Firm plan on your Mac, then open the portal when needed:

```bash
navigator legal-plans --firm <firm> portal --plan ARAG enroll --account <portal-username>
navigator legal-plans --firm <firm> portal --plan ARAG open
navigator legal-plans --firm <firm> portal --plan ARAG status
```

`enroll` opens the plan's portal so you can sign in, including any MFA or CAPTCHA. Enter the same password twice at the
hidden prompt. The password is stored only in the macOS Keychain, as an Internet password for each approved origin's
host. Navigator saves a [Plan Portal Binding](glossary/plan-portal-binding.md) with the provider, account, exact
origins, and an opaque credential reference. The approved origin defaults to the plan's portal URL. Repeat `--origin
<https-origin>` to approve exact origins.

`open` reuses a valid browser session. If the portal asks you to sign in, your password manager offers the enrolled
account only on an approved origin. Navigator refuses a different origin, a different `--account`, or a missing Keychain
item. After a password rotation, run `enroll --replace` and confirm the replacement. The password never appears in
arguments, output, logs, or Git.

Record a plan once per Firm, with the portal and contact the Firm actually uses:

```bash
navigator legal-plans --firm <firm-id> --host <host> create --name ARAG \
  --portal https://www.araglegal.com/account
navigator legal-plans --firm "Example Practice PC" --host <host> list
```

`--firm` accepts a Firm UUID or a display name. Display names resolve case-insensitively in the caller's authorized Firm
directory. A Firm member without directory access can run `list` with the UUID.

`create` needs the `manage_legal_plans` capability, which only Owner and an Admin of the Firm hold.

Upload the plan's logo as a site asset, then name its key. Every tab of the plan's matters shows it:

```bash
navigator site asset upload --host <host> <file> --key brand/plans/<plan>.svg
navigator legal-plans --firm <firm> logo --plan <plan> --asset brand/plans/<plan>.svg
```

Record the one address the Firm writes from on every plan matter:

```bash
navigator site firm plan-contact-email <firm-slug> contact@example.com --host <host>
```

`navigator mail draft` then writes that address in `From:` when the Project has a Legal Plan. Add it first in Gmail
under Settings > Accounts > Send mail as. Without that, Gmail would send from the lawyer's own address, so the command
saves no draft and says why. When Navigator cannot be reached to check the Project, the command warns and the draft
keeps the lawyer's own address.

## Configure filing rules and rates from a private checkout

An Owner or Firm Admin keeps one YAML file per plan in the Firm's private [Firm Library](glossary/firm-library.md)
checkout, `<firm-slug>/library`, or in another approved private repository. Plan rates are negotiated terms: they live
only in that private file and in the Firm's database rows, never in this public repository, a Project repository, or a
public page. Supply the file's path explicitly. The import updates only the selected Firm and can validate the entire
document without saving it.

```yaml
name: Example Plan
filing_rules:
  - benefit_code: EXAMPLE-REVIEW
    effective_on: 2026-01-01
    trigger: service_completed
    filing_window_days: 30
    filing_destination: https://claims.example/
    filer: Handling lawyer
fee_schedule:
  - matter_type: letter
    state: ny
    covered_benefit: Demand letter
    effective_on: 2026-01-01
    plan_fee_cents: 10000
    supplemental_hourly_cents: 15000
```

```bash
navigator legal-plans --firm <firm> configure --file <private-yaml> --dry-run
navigator legal-plans --firm <firm> configure --file <private-yaml>
```

Use one benefit rule per exact code and effective date. The service date selects the latest applicable version when a
claim first records its rule. A version accepts identical retries. For revised terms, enter a new effective date. Use
`hours_exhausted`, `matter_closed`, or `hours_exhausted_or_matter_closed` when the verified agreement uses those
milestones. Omit `filing_window_days` if the agreement supplies no verified calendar-day window. The billing views show
the filer, destination and any due date for unfiled claims. The claim packet uses the same recorded rule. Store member
identifiers, claim evidence and credentials in approved matter and provider systems. Keep negotiated terms private.

Each `fee_schedule` row is a [Plan Fee Schedule](glossary/plan-fee-schedule.md): what the plan pays for one covered
benefit of one [matter type](glossary/plan-matter-type.md) in one state, in integer cents, with any hourly or flat
amount billed beyond the benefit. Rows follow the filing-rule versioning: an identical retry adds nothing, different
amounts on the same date are refused, and a rate change is a new `effective_on`. The example amounts are synthetic.

A plan matter's Finances tab shows the lawyer, under **Fee structure**, the plan and Plan Case Number, the verified
terms recorded for that matter, and the plan's fees in effect today for the matter's matter type and state. A matter
with no Legal Plan says so. Clients never see these rates.

## Version an ARAG claim blank

A Firm administrator can register an approved AcroForm blank and private JSON field map. Use the provider's revision
identifier. Navigator checks each named field, type, and selection against the exact PDF. Registration records its
SHA-256 checksum and activates the version. A repeated registration retains its ID and current active status.

```bash
navigator legal-plans --firm "$firm" claim-forms --plan "$plan_id" register \
  --version "$provider_version" --pdf "$blank" --mapping "$field_map"
navigator legal-plans --firm "$firm" claim-forms --plan "$plan_id" list
navigator legal-plans --firm "$firm" claim-forms --plan "$plan_id" download \
  --version "$version_id" --out "$private_blank_path"
```

The map is a JSON array. Each item names a source key, the exact PDF field, and the field type. For a button or choice,
supply the PDF's exact selectable values.

```json
[
  {"source":"lawyer_name","field":"LawyerName","kind":"text"},
  {"source":"service_type","field":"Service","kind":"button","values":["Review","Advice"]}
]
```

Use the registered version UUID to retrieve a blank for an existing draft. Keep filled copies with their Project.

## A plan matter, from referral to payment

1. **Case request.** The plan emails a case request that names its Plan Case Number. ARAG asks the Firm to answer
   *Interested* or *No thanks* in the portal. LegalEASE asks it to accept in LAMP, or to reply to a referral email.
   Unanswered requests expire.
2. **Selection.** The member chooses the Firm, and the plan confirms it. ARAG sends a CaseAssist confirmation, and
   LegalEASE sends an acceptance notice with the benefit code and claim steps.
3. **Open the Pitch.** In the serving Brand's portal, open **Plan intake** from **Triage review**. Confirm the
   member's name and verified email if the notice lacks an identified Person. Review conflicts, confirm the Project
   code, and take the referral after the Firm decides to accept it. The Pitch records the Firm's Legal Plan, the
   provider's case number, and any member ID. If a staged row lacks a case number, verify it against the original
   notice. Confirm the type of work or leave it unclassified when the notice does not establish a supported type.

   ARAG and LegalEASE referrals open a [Legal Plan Onboarding](glossary/legal-plan-onboarding.md) Notation for lawyer
   review. The lawyer handles provider confirmation and member contact separately.

   For an existing Project, add the Firm's plan name under `project` in its private `navigator.yaml`.

   ```yaml
   project:
     legal_plan: ARAG
   ```

   Run `navigator project set --apply-legal-plan --dry-run` to verify the link, then run `navigator project set
   --apply-legal-plan` to apply it. The plan name resolves within the Project's Firm, and an existing link to a
   different plan requires review. A new scaffold copies the plan name from Navigator when the Project already has a
   link. `navigator project set --from-live` fills a missing name on an existing checkout.

   Set a Project's plan and verified benefit from its checkout. This also declares the Firm's canonical plan name in
   `navigator.yaml`. The Plan Case Number, member ID, intake dates, and verified benefit terms stay in Navigator.

   ```bash
   navigator project legal-plan set --plan LegalEASE --benefit-code SAMPLE-BENEFIT \
     --cap-shape hourly-cap --cap-minutes 240 \
     --plan-rate-cents-per-hour 9000 --paralegal-rate-cents-per-hour 4500
   ```

   The example uses synthetic terms. When setting a cap shape, enter the complete terms from the verified authorization.
   If the engagement separately establishes a member-paid hourly rate, include `--member-rate-cents-per-hour` with those
   terms.

   `navigator project legal-plan show` displays the recorded terms.

4. **Engagement letter.** The fee section says the plan pays, names the Plan Case Number, and states what the plan does
   not cover. The Firm tells the client in writing before doing uncovered work.
5. **Claim.** When the matter completes, or a plan's early-claim rule allows, file the claim the plan's way (see the
   table). Then record `--closed-on`.

## Claims and collections

The collections report puts eligible filings with the earliest verified deadline first within each carrier. Use the
recorded amount and days elapsed to follow up on submitted claims. Review closed matters without a recorded claim
against the provider's benefit and the matter's billing history.

Start with `navigator billing`. **Needs my action** lists your time awaiting review and claims on matters where you are
the responsible lawyer. Review it with `navigator project time` or on the Project's Finances tab. **My time** shows your
time across matters. Run `navigator project billing` from the checkout for the matter view, or pass `--project
<code-or-uuid>`. The matter view shows the team's time and keeps review actions for staged time specific to the
signed-in timekeeper. Add `--json` for structured output.

The **Accruing** section shows configured claims still waiting for a filing milestone. For a capped-hours benefit, it
shows the minutes used and remaining. Once eligible, the claim moves to **Needs my action** for its responsible lawyer.
When the provider explicitly permits an interim filing, use `billing prepare --interim-authorization <reference>` to
preserve that evidence on the claim.

Open plan matters in the report show the recorded hourly coverage ceiling when both the covered minutes and the plan
rate are verified. Recorded and filed fees for that benefit draw from the same ceiling. Each claim applies its higher
amount once. Matters lacking a verified hourly ceiling appear in the unverified count. The totals cover the Projects
visible to that billing report.

### Report plan-billable work on every plan matter

`navigator legal-plans --firm <firm-id> --host <host> billable` prints one row for each plan matter you can see,
including matters with no claim, and confirmed totals for each plan. Use `--json` for structured output and
`--missing-terms` to focus on open benefit terms. The report keeps the full plan totals.

| Column | What it shows |
| --- | --- |
| Plan | Logged billable time at the plan's rates, limited by the cap, less the amounts of submitted claims. |
| Member | Time past an hourly cap at the member rate. Zero for a dollar cap or a flat fee. |
| Expenses | Confirmed, unbilled Project Costs. The member pays these; they stay out of the plan amount. |
| Status | Accruing, ready to claim, claimed, paid, missing terms, or unknown. |
| Missing terms | Each blank term the amount needs. |

- Time logged by a Clerk takes the paralegal rate. All other time takes the plan rate. Attorney time fills an hourly cap
  first.
- Work is ready to claim when its cap is used, or when the Project is closed or carries `--closed-on`. Until then it is
  accruing. Logged work on a flat fee is ready to claim.
- A matter is claimed when submitted claims cover the plan amount, and paid when confirmed cash covers those claims.
- A matter with a blank benefit, cap, or rate prints `unknown` for its plan and member amounts and stays out of the
  plan's totals. So does a contested and uncontested benefit, a consultation-only benefit, and a matter with a submitted
  claim that records no amount. Record the terms with `navigator project legal-plan set`.
- Expenses print `unknown` when a cost is not in USD.

### Record time from the CLI

Hourly benefits are claimed from recorded time. `navigator project time` records work that has no commit, such as calls,
emails, court appearances, and document review, and reviews it before it is billed. Run it from the Project checkout or
pass `--project <code-or-uuid>` and `--host <host>`.

```bash
navigator project time add --review --performed-on 2026-11-20 --minutes 30 --narrative "Call with opposing counsel"
navigator project time list --status pending-review
navigator project time edit <id> --hours 0.3
navigator project time approve <id>
navigator project time approve <id> --charge plan-claim --claim <claim-uuid>
navigator project time discard <id>
```

`add` records a [Time Entry](glossary/time-entry.md). Use `--review` to leave a [Time Entry
Proposal](glossary/time-entry-proposal.md) pending, as shown above. A past date marks the work as backfilled.
`--timekeeper <email-or-uuid>` credits another firm-side participant. Pass a stable `--request-id <uuid>` when a script
may retry so it returns the first result. `approve` prices pending time into a Time Entry and is safe to repeat.
`list --status` reads `pending-review`, `approved`, `unbilled`, `billed`, or `discarded`. The pending list includes
[Billing Annotations](glossary/billing-annotation.md) awaiting review. Supply the invoice wording with `--narrative`
when approving an annotation. Use `--minutes` to record less than the change attested.

`edit` changes an entry's `--hours` (or `--minutes`), `--narrative`, or `--performed-on`, the same edit the time screen
makes. It takes any id `list` prints: pending time is changed in review, and saved time is changed on its Time Entry, by
the Time Entry id or the id `add` printed, until the entry is invoiced or written off. Only the attorney who did the
work, or an Owner or Admin, may edit saved time, and its history keeps the earlier version.

`navigator project time backfill` proposes entries from the Project's dated record: each Communication, filed document,
completed Deadline, and e-filing not yet proposed. It prints the default minutes it used. Add `--since <date>` to limit
the record and `--dry-run` to preview without writing. Nothing is approved until the lawyer reviews each proposal, and a
second run proposes nothing already proposed, approved, or discarded.

Run `navigator legal-plans --firm <firm> collections --filing-review` to see the number of claims awaiting filing review
and their verified dollar amount for ARAG and LegalEASE. The report includes the Projects you can access. Add
`--totals-only` for the Firm-wide view with plan-metrics access. Completed and prepared claims enter the count once
their fee terms establish an amount. Capped fees include only authorized minutes worked. A submitted claim leaves the
filing-review queue. The lawyer checks the carrier’s filing conditions before submission.

Projected fees use completed work and verified terms. For a plan claim, read the projected fee, amount filed, approved
outstanding balance, and net cash received as stages of the same claim. A payment reduces the outstanding balance. A
confirmed reversal reduces net cash. Work missing a verified fee stays visible for follow-up.

The contingency section shows the signed agreement's stage percentages and whether costs come out before or after the
fee. A lawyer's recovery estimate describes possible outcomes. Confirmed fees and recovered costs come from the recorded
matter outcome. A hybrid agreement may also authorize an hourly fee.

Record covered work as a [Legal Plan Claim](glossary/legal-plan-claim.md) on the Project, including after closure. Match
confirmation against the Firm, plan, Plan Case Number, and claim reference. If the reference or case is ambiguous, check
the provider record before recording evidence. A case number alone can identify several claims.

- **ARAG advice only.** For a covered consultation followed by declining representation, review the CaseAssist
  coverage, service date, and actual time. In Get Paid, find the CaseAssist case and look for Decline → Decline
  Services. Enter the advice date and actual time, and use an accurate decline reason. Ask ARAG for the correct option
  if none fits. Record the consultation benefit and use `arag_advice_only`; use `arag_representation` for covered work
  under an accepted representation. The attorney checks the current portal and attests before submitting.
- **LegalEASE.** Check the LAMP case and written authorization. Use `legal_ease_legal_guard` for an insured referral
  with its claim form, and `legal_ease_payment_authorization` for the separate non-LegalGuard route. Use the authorized
  fixed fee or approved rate and covered minutes for that case. Track additional minutes as pending until written
  approval. Follow the [provider's payment instructions](https://www.legaleaseplan.com/page/provider-info).

Before submission, review the claim:

```bash
navigator project billing review --claim <claim-uuid>
navigator project billing review --claim <claim-uuid> --by-complaint
```

The review shows the verified amount and fee shape, separating a fixed fee from an hourly rate and cap. It compares
confirmed minutes with unbilled recorded time, lists other claims on the Plan Case Number, and flags a duplicate for the
same work. It lists the fields to prefill, the evidence ready to attach, and what still needs evidence. Use `--citation
<number>` for the case's citation. Use `--by-complaint` when a case proceeds by complaint with no separate citation. The
review then reports that no citation exists, asks for the verified case number and court-stamped complaint, and tells
you to stop if the provider's form requires a citation. It writes nothing. The lawyer accepts terms, certifies, signs,
and submits through the provider's process.

After the provider accepts one filing for several prepared entries on the same plan case, run
`navigator project billing group`. Pass the primary entry as `--claim`, the filing date as `--on`, the
`--provider-reference`, and the full amount as `--claimed-cents`. Enter each share as `--allocation CLAIM_UUID=CENTS`,
including the primary entry. The shares must add up to the filed amount. Use the existing primary claim when it holds
the filing reference. Record the receipt, approval and payment on that claim.

After submission, file the provider's original confirmation on the claim. Save an emailed confirmation as `.eml`, keep a
downloaded file, or save a browser-only receipt as a PDF or screenshot:

```bash
navigator project billing receipt --claim <claim-uuid> --on 2026-11-02 \
  --provider-reference sample-claim --filed-cents 8000 --file confirmation.pdf
```

The receipt must match the claim's provider reference, filed date, and filed amount. It files the original as an
internal Project document and records the submission, or matches the one already recorded. It completes the claim's
filing Deadline. A retry with the same provider reference or `--message-id` returns the first filing without a new
document or claim event. Approval and payment remain separate events. The receipt never adds a Time Entry or reopens a
completed Deadline.

### Match a payment to its claims

A provider's payment notice names only a payment number. Its Explanation of Payment lists each claim paid, by the
provider's claim number, and the amount paid on it. Read the notice and the Explanation of Payment through the Gmail
connector, and the deposit from the bank, and write them to a private remittance file outside Git:

```json
{"payments": [{
  "notice": {"payment_number": "SAMPLE-PAYMENT", "paid_on": "2026-12-01", "total_cents": 13000,
             "notice_message_id": "<gmail-message-id>",
             "lines": [{"claim_reference": "sample-claim", "cents": 8000},
                       {"claim_reference": "sample-claim-2", "cents": 5000}],
             "deposit": {"cents": 13000, "deposited_on": "2026-12-03"}},
  "explanation": "explanation-of-payment.pdf"
}]}
```

```bash
navigator legal-plans --firm <firm> payments match --input remittance.json
navigator legal-plans --firm <firm> payments match --input remittance.json --write
```

Each paid line is matched to the one claim, across the Firm's Projects you can see, whose recorded provider reference is
that claim number. The deposit must equal the payment total and arrive on or within 14 days after the payment date;
otherwise nothing from that payment is written. Without `--write` the command records nothing and reports, per line, the
matched Project and claim and its action: `record_payment`, `already_recorded`, or `review` with the reason. A line
below what the claim still awaits carries `short_by_cents`. A line that matches no claim, or more than one, is left for
the lawyer's review.

With `--write`, the Explanation of Payment is filed as an internal document on each Project with a line to record, and
each claim gets one `payment` event with the payment number as its reference. A payment whose lines span Projects names
other matters, so it is never filed whole: give `project_explanations`, each Project's own extract keyed by the Project
code the dry run reports, in place of `explanation`. Running the same payment again records only what is still missing.

Run these commands from the Project checkout or pass `--project <code-or-uuid>` before the action. Pass `--host <host>`
before the action if needed. The amounts in this example are synthetic.

```bash
navigator project billing work --service arag-advice-only --benefit SAMPLE-CONSULT \
  --performed-on 2026-11-01 --attorney-minutes 30 \
  --authorization-reference sample-benefit --fixed-cents 8000
navigator project billing prepare --claim <claim-uuid> --on 2026-11-01
navigator project billing submit --claim <claim-uuid> --on 2026-11-02 \
  --provider-reference sample-claim --claimed-cents 8000
navigator project billing pay --claim <claim-uuid> --on 2026-11-10 \
  --reference sample-remittance --cents 8000
navigator project billing
```

To backfill claims paid before matching existed, list the Firm's Projects, open or closed, with
`navigator project list --json`. For each submitted or approved claim, find its provider payment notices and Explanation
of Payment documents through the Gmail connector, and put every payment in one remittance file. The dry run reports, per
line, the proposed payment number, amount, date, and evidence, and its `review` list names every line, across all
payments, that matches no claim. A claim that already shows a payment entered by hand for the line's amount gets
`add_reference`: with `--write`, a `payment_referenced` event ties the payment number to that payment without adding
cash. A second `--write` changes nothing.

### File a claim packet

An ARAG initial consultation can use the Firm's active [Legal Plan Claim Form](glossary/legal-plan-claim-form.md). Use
`navigator project billing member-birth-date` to check for the verified birth date and open the signed-in form.
`navigator project billing consultation-draft --claim <claim> --form <version> --request <uuid>` fills the editable
blank and reports missing fields with the protected review link. Reuse the request UUID to read the same draft after a
retry. The signature remains for the lawyer to complete.

The field map uses `consultation` for the initial-consultation radio group with one approved value. The available text
sources are `member_name`, `member_id`, `date_of_birth`, `firm_name`, `attorney_name`, `case_number`, `benefit_code`,
`first_service_date`, `last_service_date`, `attorney_minutes`, `rate`, and `claim_amount`.

`navigator legal-plans --firm <firm> practice-economics` gives the Firm's authorized administrator the last 12 months of
recorded intake, matter activity, billed amounts, receipts, and plan yield by logged attorney time. The report preserves
unknown classifications and separates amounts by currency and source ledger.

A plan that takes claims by email wants a claim form, an itemized invoice, and proof in one message. `billing packet`
writes them as one PDF, files it on the Project as an internal invoice document, and links it to the claim:

```bash
navigator project billing packet --claim <claim-uuid> --out claim.pdf
navigator project billing submit --claim <claim-uuid> --on 2026-11-02 --sent-message <gmail-message-id>
navigator project billing reference --claim <claim-uuid> --on 2026-11-09 --provider-reference sample-claim
```

The form takes the plan, Plan Case Number, member ID, member, and plan type (the benefit code) from the Project's plan
link. The invoice names the Firm's billing entity, the service dates, each linked Time Entry or the attested minutes,
the fixed fee or hourly terms, the covered amount, and the member share. The proof pages are the filed PDFs themselves.
A packet for the same claim and content files once; the output names any proof the Project lacks.

Where the claim goes comes from the Firm's rules for the plan, not from Navigator. A Firm admin records them once per
plan; `{case_number}` in the subject becomes the Plan Case Number:

```bash
navigator legal-plans --firm <firm> claim-filing --plan <plan> --file-with claims@example.com \
  --subject "Claim Submission {case_number}" --invoice-to invoices@example.com --proof engagement-letter
```

Without rules the packet includes the signed engagement letter. `--proof filed-document` adds the latest e-filed
document. Email the packet as a draft for the lawyer to send, then record the filing with `submit --sent-message`: the
claim shows as submitted and awaiting payment, and leaves the filing queue. Add the provider's reference with
`reference` when it arrives. One sent message evidences one claim.

Use the claim UUID printed by `work` for later actions. If two claims share the same benefit, service type, and
completion date, give them distinct, stable `--work-key` labels. Retry an action with the same arguments and evidence
date. Use `--time-entry <uuid>` in place of `--attorney-minutes` to reuse recorded time. Use `--rate-cents-per-hour`,
`--covered-minutes`, and `--pending-minutes` for a capped authorization.

For structured imports, `navigator project billing record --input -` reads one JSON event from stdin. Use the same claim
UUID for every event on that claim and a new event UUID for each new action. A retry uses the original event UUID with
its original payload.

This synthetic ARAG consultation example supplies an explicitly verified fixed benefit. Amounts are integer cents. Use
existing `time_entry_ids` from the Project or enter actual `attorney_minutes`. For a capped authorization, use
`authorization.type = "capped_hours"` with `reference`, `rate_cents_per_hour`, `covered_minutes`, and `pending_minutes`.
If terms are missing, omit `authorization` and review the claim before preparation.

```json
{
  "claim_id": "959fd8d0-6a88-4f4d-9ed2-d02f6827d6e0",
  "event_id": "c030db25-a7fa-433d-ac9a-f6cc8b88d9f0",
  "occurred_on": "2026-11-01",
  "event": {
    "type": "work_recorded",
    "work": {
      "service": "arag_advice_only",
      "benefit": "SAMPLE-CONSULT",
      "performed_on": "2026-11-01",
      "attorney_minutes": 30,
      "authorization": {"type": "fixed_fee", "reference": "sample-benefit", "cents": 8000}
    }
  }
}
```

Reuse the outer fields with a fresh event UUID and the date of each action.

| Event `type` | Fields in `event` | When to record it |
| -- | -- | -- |
| `authorization_confirmed` | `authorization` | The provider verifies or revises the benefit terms. |
| `prepared` | None | The completed work has a verified payable amount and is ready for manual filing. |
| `submission` | `provider_reference` or `sent_message_id`, optional `claimed_cents` | The lawyer confirms the filing. |
| `group_submission` | `provider_reference`, `claimed_cents`, `allocations` | One filing covers several work entries. |
| `provider_reference` | `provider_reference` | The provider answers an email-filed claim with its reference. |
| `approval` | `reference`, `cents` | The provider confirms the amount approved. |
| `denial` | `reference` | The provider denies the claim or the remaining balance. |
| `correction` | `provider_reference`, optional `claimed_cents` | The lawyer confirms a corrected filing. |
| `payment` | `reference`, `cents` | Confirm one payment per remittance line. Matching adds its own `remittance`. |
| `reversal` | `reference`, `cents` | A refund or reversal is confirmed. Use its own evidence reference. |

Use the personal worklist to review eligible completed work awaiting filing, missing terms, outstanding approvals, and
denials. Closed matters can still need a claim or payment reconciliation. Firm-wide totals remain available to operators
with the plan-metrics capability through the Firm collections report.

## Disengage from a plan matter

After the lawyer confirms the covered work is complete, ARAG and LegalEASE matters use the same `navigator project
offboard` workflow. Draft the [Disengagement Letter](glossary/disengagement-letter.md) from the verified outcome and the
client's remaining obligations:

```bash
navigator project offboard --outcome "The citation was dismissed." \
  --obligation "Pay the remaining court fee by the date on the court's notice."
```

Use `--no-obligations` when nothing remains for the client. The Draft names the plan's billing terms and the Plan Case
Number. The command refuses to draft without a stated outcome, obligations, or Plan Case Number. Edit and commit the
Draft, then run `navigator project offboard` to open it for lawyer review. The lawyer sends the letter.

File the exact sent copy and its delivery evidence. The delivery date is the lawyer's confirmation:

```bash
navigator project offboard --sent-letter sent.pdf --delivery-evidence delivery.eml \
  --sent-message <gmail-message-id> --delivered-on 2026-11-03
navigator project offboard --status
```

`--status` reports the Draft, sent copy, delivery evidence, each claim's stage, and the Project's closure status
separately. A Draft is never treated as delivery, and a submitted claim is never treated as payment. Filing again with
the same sent message adds nothing. Another message is refused. A plan matter closes with `navigator project offboard`
only after delivery is filed.

## Correspondence

The matter's Communications tab lists its history with the plan: each claim filing, decision, and payment, and each
filed email with one of the plan's recorded addresses or another address on the same domain. An address on a public mail
service, such as Gmail, matches only exactly. The draft button opens the lawyer's own mail program, which chooses the
sender, so the tab names the address to choose.

Plan email is matter correspondence, so log it as a [Communication](glossary/communication.md) on the Project. Each
email is one row with `--source-ref gmail:<message id>`, so re-saving the same message returns the existing row:

```bash
navigator project communication create --project <code> --channel email_inbound --direction inbound \
  --counterparty <sender> --role other --at <RFC 3339> --subject "<subject>" \
  --source-ref gmail:<message id> --body-file <summary.md>
```

Case requests for referrals the Firm never accepted belong to no Project. Leave them in the mailbox.

## How the inbox routes plan email

Plan email names a matter only by its Plan Case Number. The plan's member name can differ from the client's, and a
client may write from an address the plan never mentioned. The [Omnichannel Inbox](glossary/inbox.md) therefore treats
the Plan Case Number as a matter identifier:

- **Route by number.** A subject or body that cites one Project's Plan Case Number for the sending plan suggests that
  Project with full confidence, ahead of the classifier.
- **Collapse case requests.** Case requests for numbers no Project carries are offers, not correspondence. The inbox
  groups them per plan with their expiry, apart from the matter queue.
- **Track plan status.** Request, confirmation, acceptance, and claim notices move one plan status per Project, so the
  matter view shows what is waiting on the Firm.

The Plan Case Number column and the `navigator project legal-plan` link come first, because they give every rule above
its key.
