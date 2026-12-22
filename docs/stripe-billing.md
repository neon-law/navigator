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
have no trust account of their own, listed only once the Firm has confirmed that state's rules allow it.

Every invoice collects into the matter's state IOLTA. A retainer invoice holds the client's money there until it is
earned; a work invoice is drawn against that retainer, and the earned money moves from the IOLTA to Operating. Billing
straight to Operating is an exception: a firm lawyer on the matter asks for it (`--account operating`, or the reason on
the Billing tab), and an [Invoice Destination Approval](glossary/invoice-destination-approval.md) records the lawyer and
the reason. An advance, a deposit, or an unearned flat fee never collects into Operating. A matter with no route is
refused, and a missing route never moves money to Operating. A configured destination with an unavailable credential
blocks the draft. The matter's **Details** card shows its jurisdiction and the IOLTA its invoices collect into.

Nevada, California, and Washington each have their own Stripe account in the Firm's Stripe organization. Their route
sets `dedicated: true` (deployed Nevada routes may still spell it `dedicated_nevada`) and bills with that account's own
Firm key: `STRIPE_NEVADA_APP_KEY`, `STRIPE_CALIFORNIA_APP_KEY`, or `STRIPE_WASHINGTON_APP_KEY`. The key's authenticated
account ID must match the route's `account`. Any other state uses a connected account on the Firm's platform credential
(`STRIPE_OPERATING_APP_KEY`), and every request targets that connected account. Staging accepts sandbox credentials.
Production accepts live credentials.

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

## Durable invoice delivery

The lawyer's existing Send Invoice action authorizes a DBOS execution on the web host. Concurrent requests for the same
Matter Invoice join the active send. The workflow checkpoints Stripe submission and portal publication separately. Both
the CLI and portal receive the saved Matter Invoice when the workflow finishes.

Stripe finalization and sending reuse the Matter Invoice's existing idempotency keys. On recovery after an ambiguous
send, the workflow checks the frozen Stripe account for an invoice-sent event before retrying. If the approval is past
the retry window, the workflow can record an observed send but needs a fresh authorized request before issuing another
provider write. The DBOS journal stores identifiers and send outcomes. It never stores the invoice PDF or hosted payment
link.

## Reconciliation

Signed Stripe events, nightly reconciliation, and **Refresh from Stripe** on the matter's Finances tab update the
existing ledger row using its Stripe account and invoice ID. A matching `invoice.sent` event makes a Navigator draft
sent from the Stripe Dashboard visible to the client. A finalized invoice stays private until there is send evidence.
Refresh reads [Stripe’s 30-day event history](https://docs.stripe.com/api/events/list) without sending another email.

Register a hand-issued invoice with `navigator project invoice import-stripe`. Use `project invoice link-time` and
`project invoice link-cost` to associate each item with the registered invoice.

## Record time using Project history

In **Time entries**, choose a matter and a billing period. Open **View Git history for this period** and use a commit to
fill the matter, date, and description. Edit the description for the client, enter the actual time, and save.

The [Daily Time Review](glossary/daily-time-review.md) on **Time entries** shows the lawyer's recorded minutes at the 5
p.m. Eastern cutoff. Use **Add more time** to enter missing time for the review date.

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

## Stripe webhooks and the missed-event check

Stripe notifications at `/webhook/stripe/{firm}/{account}` refresh the Firm's invoices from their authenticated provider
account. Point each account's Stripe webhook destination there for the `invoice.*` events, then store its signing secret
with `navigator site firm secret set --kind webhook`. A draft deleted in Stripe before it was sent becomes void in
Navigator, and its Time Entries and Project Costs return to unbilled.

An hourly missed-event check reads every provider-bound open invoice and every recently updated one from Stripe, as
Refresh from Stripe does, so a payment, a send, or a draft deleted in Stripe shows within the hour. It runs unless
`NAVIGATOR_DBOS_STRIPE_INVOICE_RECONCILIATION_ENABLED=false`.

## Link existing Stripe charges to time and costs

For work billed directly in Stripe, import the issued invoice with `navigator project invoice import-stripe
<stripe-invoice-id>`; choose `--account operating` for an invoice issued on Operating. Navigator verifies the invoice on
that account and records it once. On the matter's Finances tab, select that invoice beside each unbilled Time Entry or
confirmed expense it covers, or run `navigator project invoice link-time <invoice-uuid> <entry-uuid>` and `link-cost
<invoice-uuid> <cost-uuid>`. Linked work leaves the next invoice preview. Linking records the existing charge without
sending an invoice or collecting payment.

## Invoice credits and replacements

A credit line takes `--credit`, `--credit-reason`, and one source: `--credit-payment <payment-uuid>` for an unused
payment balance or `--credit-transfer <journal-entry-uuid>` for a cleared trust transfer. Find a recorded payment UUID
with `navigator project invoice payments <invoice-uuid>`.

To replace an issued invoice, create a Stripe draft with `--replaces-invoice <original-uuid>` and lines that match the
original total. The draft shows the original total, payments carried, and the replacement balance. Disable collection on
the original, then the responsible lawyer runs `navigator project invoice approve-replacement <draft-uuid>
--original-inactive`. Send the reviewed draft after approval.

## Two-account provider test

Run `cargo test -p billing two_account_invoice_lifecycle -- --nocapture`. It reads `STRIPE_SANDBOX_NEVADA_SECRET_KEY`
and `STRIPE_SANDBOX_OPERATING_SECRET_KEY` from the environment. Each must be an `sk_test_` key for a distinct account.
The test skips when a key is absent and rejects malformed keys before making requests. Each run creates isolated
test-clock customers, checks invoice ownership and balances, and removes its clocks and coupon.
