# Stripe billing

Navigator drafts matter invoices in Stripe for lawyer review. The Matter Invoice ledger tracks payments and the
outstanding balance.

## Stripe draft routing

A Project's Jujutsu repository declares its governing jurisdiction as `project.jurisdiction: NV` in `navigator.yaml`.
Run `navigator project sync` to project that code to the Project before generating an invoice. An absent declaration
leaves the current Project jurisdiction in place.

Each payment destination belongs to one Firm and one state. Before enabling collection, verify the payout bank, client
ownership, and how the processor handles fees and chargebacks. Keep the bank verification in the private Firm record.
Configure `NAVIGATOR_STRIPE_TRUST_ROUTES` in that deployment with a JSON array. Each entry has the Firm UUID in `firm`,
the two-letter `state`, and the verified Stripe account ID in `account`. Account IDs must be distinct across
destinations. A Nevada route may list `fallback_states`: states whose matters collect into the Nevada IOLTA while they
have no trust account of their own, listed only once the Firm has confirmed that state's rules allow it. Billed time and
reimbursed expenses are earned when invoiced, so their invoice collects into the Firm's Operating account by default,
with an [Invoice Destination Approval](glossary/invoice-destination-approval.md) recording the firm lawyer and the
reason (`--reason` overrides the default; `--account trust` keeps an invoice in trust). An advance, a deposit, or an
unearned flat fee collects into trust: a matter with no route is refused, and a missing route never moves unearned money
to Operating. A configured destination with an unavailable credential blocks the draft.

Connected accounts use the Firm's platform credential (`STRIPE_OPERATING_APP_KEY`). Every customer, draft, and invoice
item request targets the selected connected account. Trust drafts require an account distinct from the platform. A
dedicated Nevada credential uses `dedicated_nevada: true` in its route and the Firm's `STRIPE_NEVADA_APP_KEY`. Its
authenticated account ID must match the registered destination. Staging accepts sandbox credentials. Production accepts
live credentials.

Store each account's provider key through Firm integration secrets: a stored key makes that account usable, with no
deployment switch. On GKE, the deployment-owned `navigator-stripe-routing` ConfigMap supplies the `trust-routes` entry
with the Firm and state destinations described above. Restart the web deployment after changing this ConfigMap.

Navigator creates an unsent draft on the authenticated Stripe account and reserves the underlying work for review. The
draft retains the account and invoice identity so a retry cannot silently move to a different account. The billed
Person's Stripe Customer is saved per account and reused. The lawyer reviews the draft and runs `navigator project
invoice send <id>`; a zero-balance invoice is finalized as a record and never sent. `void` and `uncollectible` take a
reason, and `payment` records a full or partial payment received outside Stripe. Navigator does not calculate a card
surcharge.

```bash
navigator project invoice create --line "Retainer=1,500" --advance --terms net-15
navigator project invoice create --line "Consultation=500" --write-off 1:Courtesy --credit 100 --credit-reason "Deposit received"
navigator project invoice send <id>
navigator project invoice record --method check --external-id 1001 --amount 250 --issued-on 2026-11-27 --paid
```

Use **Advance deposit** on the matter's Billing tab to draft a reviewed amount for unearned funds. Set the USD amount
and description and confirm the matter's state trust destination. The resulting Matter Billing Batch has one advance
deposit line and consumes no time or expenses. The draft stays unsent, and any eventual deposit remains trust money
until properly earned and withdrawn.

Recurring Offerings use a separate hosted Checkout path with renewal consent and online cancellation. Its activation,
fee-handling prerequisites, and verification are in [privacy and recurring purchases](privacy-and-purchases.md).

## Customer identity and drift

Navigator keeps one Stripe Customer for each billed Person in each of the Firm's Stripe accounts. It copies the Person's
name and email to their linked Customers and sets only the Navigator Person ID in Customer metadata. A Person edit
refreshes existing Customers across accounts. If Stripe is unavailable, the Person record remains authoritative and a
new edit or the next invoice for that account retries the synchronization.

A Firm administrator can run `navigator firm stripe-customers reconcile --firm "$FIRM_ID"` to review missing Persons,
identity drift, and duplicate email groups separately for each Stripe account. The report makes no provider writes. It
lists Customer and Person IDs so the administrator can review the records in their original account.

## Money collected outside Stripe

A check, a wire, or cash is recorded on the same ledger with `navigator project invoice record`, naming its method and
its check number, wire reference, or receipt number. A document pointer identifies its invoice by Stripe invoice ID or
by source and external ID.

**A trust receipt is not an invoice.** A client's deposit into the firm's IOLTA account is a bank transaction on a
pooled trust account. What connects the two is the **withdrawal**: when the firm draws earned fees out of trust, its
allocation lines name the Matter Invoices it settles, and each matter's share posts against that matter's trust ledger.
See [`trust-accounting.md`](trust-accounting.md).

## A Client's self-serve Purchase is collected through Stripe

A signed-in Client may buy an [Offering](glossary/offering.md) at its published price from `/purchases`: a consultation,
or a Delete Your Data plan billed monthly or yearly. That [Purchase](glossary/purchase.md) belongs to the client. It
lives in the PostgreSQL `purchase` table and collects into the Firm's Stripe Operating account. Whether Purchases stay
outside trust-first collection is open in LAW-362.

1. `portal::purchases::buy` reserves the Purchase on the Firm's Stripe account, then creates, finalizes, and sends a
   Stripe invoice due in 14 days. Every write carries the Purchase id as its `Idempotency-Key`; an interrupted attempt
   older than Stripe's 24-hour key window needs reconciliation instead of a second invoice. The Client pays on the
   hosted invoice page.
2. `portal::purchases::activate_if_paid` turns the Purchase active once Stripe reports the invoice `paid` in full.
3. A monthly or yearly plan uses Stripe Checkout and a Stripe subscription; see [privacy and recurring
   purchases](privacy-and-purchases.md).

The DBOS `PurchaseActivation` schedule runs step 2 every five minutes; the purchase page also runs it for the viewer's
open invoices. The page refuses to sell a consultation unless the deployment enables the Operating Stripe route.

The monthly Legal Sandbox reset bills each subscriber's closed-month overage the same way: one sent Stripe invoice on
the account and Customer of their Stripe subscription. A subscriber whose plan predates Stripe has no Stripe account to
bill and is reported as skipped.

## Where the price comes from: the matter, agreed per client

There is no catalog and no published price for matters. Every engagement is bespoke: lawyers agree the figure with the
client for that matter, and the invoice Navigator drafts is what was billed. The pooled IOLTA account a matter's client
funds sit in is derived from the matter's jurisdiction, as described in [`trust-accounting.md`](trust-accounting.md).

## Reconciliation

Signed Stripe events, nightly reconciliation, and **Refresh from Stripe** on the matter's Finances tab update the
existing ledger row using its Stripe account and invoice ID. A matching `invoice.sent` event makes a Navigator draft
sent from the Stripe Dashboard visible to the client. A finalized invoice stays private until there is send evidence.
Refresh reads [Stripe’s 30-day event history](https://docs.stripe.com/api/events/list) without sending another email.

Register a hand-issued invoice with `navigator project invoice import-stripe`. Use `project invoice link-time` and
`project invoice link-cost` to associate each item with the registered invoice.

## Staging time from Jujutsu

When you choose to record actual work, run `navigator jj stage-time --hours 0.2 --date 2026-11-20` in the Project
checkout. This example stages twelve minutes for lawyer review. Use `--revision` to select another change. Navigator
writes a Billing-Time trailer in the change description, which is visible to anyone who can read the repository.

Your Jujutsu author email must match your Navigator sign-in email. The checkout's `navigator.yaml` identifies the
Project and site. Each work block retains its original change ID and UUID through a rebase. A retry with changed hours,
date, timekeeper, or change identity requires review. `navigator jj stage-time` also accepts an existing trailer.

`navigator jj push` stages the signed-in author's outgoing Billing Annotations for review. Changes with no annotation,
including routine filing on a flat-fee matter, create no Time Entry.

To catch up a span of work, run `navigator jj stage-time --since last-week` in the Project checkout. It stages every
Billing Annotation you authored in the span and lists your changes that have no hours, so you can add them with
`--revision`, `--hours`, and `--date`. `--since` takes a date, `today`, `yesterday`, `this-week`, `last-week` (Monday to
Sunday), or a count such as `7d` or `2w`; `--until` ends the span on another day. From the folder that holds your
Project checkouts, add `--all` to stage every Jujutsu checkout there. Re-running a span is safe: each annotation's UUID
is recorded once.

On the Project's Finances tab, review the time against the engagement and check for overlap with manual or timer
entries. Enter the client-facing description and approve the time, record it at no charge, or deny it with an internal
reason. An active contingency term permits hourly approval only at its agreed hybrid rate. Record eligible court fees as
receipt-backed Project Costs. Review the signed agreement for when each reimbursement is due.

The invoice preview contains approved billable work and confirmed costs. A lawyer reviews its lines and destination
before generating the batch. Review an unsent Stripe draft in the mapped account before release. To apply an advance,
verify the client's cleared and undisputed funds for this matter, the earned fee or incurred expense, and any required
notice. Allocate the verified transfer to the invoice and reconcile it in the Firm journal. Request only the remainder
from the client.

## Client invoice PDFs

The matter's client Finances tab shows issued, client-visible Matter Invoices. Stripe invoices use the finalized PDF
from the invoice's recorded Stripe account. Clients see an unavailable state when a PDF cannot be resolved.

For an invoice recorded outside Stripe, file the PDF on the same Project as a client-visible Document of kind `invoice`.
A lawyer on the matter reads the number, total, and currency from the PDF and confirms them against the ledger.

```bash
navigator project invoice attach-pdf <invoice-uuid> <document-uuid> --invoice-number INV-42 --amount 125.00 --currency USD
```

The link points to that exact Document revision. Project Cost receipts retain their own receipt links.
