# Email summaries

Support mail addressed to the configured envelope recipient is archived and keyed by a scoped digest. The durable
`EmailSummary` workflow is opt-in, but a Person record alone does not authorize sending message text to Gemini. The
worker skips every sender until an explicitly approved, verified identity can be checked against its Firm and provider
account. Intake requires SendGrid to report a passing DKIM signature aligned with the RFC From domain. The sender must
resolve to a Person with `email_confirmed`, and a Firm's Owner or Admin DRI must explicitly approve that mailbox for
this provider account and the exact assigned Project. Only that Project’s current Client DRI is eligible; the workflow
checks current participation at admission and immediately before each model request. The optional
`NAVIGATOR_SUMMARY_MATTER_PROJECT_ID` is absent when no Project is assigned, so the workflow skips model processing.
Approval and revocation are recorded in an append-only audit table. The workflow contract and model request/parse
contract are in [`durable-workflows.md`](durable-workflows.md).

## Sender acknowledgment

Mail to `support@neonlaw.com` or `staging@neonlaw.com` is saved in the Firm's shared `message` transcript before an
acknowledgment is sent, in both the summary and ordinary inbound paths. Email and SMS already use this table; WhatsApp
transport and channel support are separate work. Registered receiving Brand mailboxes resolve their owning Firm;
`NAVIGATOR_INBOX_FIRM_ID` must agree with that ownership when set and may route an unregistered mailbox. Recipients from
multiple Brands are rejected rather than attributed arbitrarily. Missing ownership fails intake without sending an
acknowledgment.

The acknowledgment uses the shared Neon Law email header and says, "We received your message and will respond soon." It
replies from the receiving mailbox (preferring the SMTP envelope over display headers), preserves email thread
references, and declares `Auto-Submitted: auto-replied`. Automatic responses, bulk/list mail, empty return paths, and
mail from either receiving mailbox are saved without an acknowledgment. Parsed-mode provider headers are retained for
these checks and for message identity.

Messages without a provider message ID use a content digest that includes attachments. A stable outbound `message`
reservation prevents duplicate acknowledgments on redelivery or concurrent requests. Provider acceptance records
`submitted` and the provider reference. An interrupted or failed send remains `unknown` and is not automatically resent:
verify the provider outcome before taking recovery action. This automatic acknowledgment confirms receipt only; it does
not authorize a Clerk's substantive reply or grant matter or promotional consent.

## Scheduled Inbox preview

Run `navigator inbox assign-matches --scheduled --dry-run` under the approved Navigator identity. The Portal requires
`NAVIGATOR_INBOX_PREVIEW_ACTOR_ID`, `NAVIGATOR_INBOX_PREVIEW_FIRM_ID`, `NAVIGATOR_INBOX_PREVIEW_BRAND`, and
`NAVIGATOR_INBOX_PREVIEW_PROVIDER_ACCOUNT`. Use the integration's recorded provider account for the receiving mailbox.
The current actor must have access to the configured Firm and the Firm must own the receiving Brand. The preview also
accepts Firm-only mail when the configured Firm and provider account match the lawyer intake's canonical mailbox.

The weekday pilot previews pending Navigator Inbox messages from that mailbox and only considers open Projects in the
same Firm and Brand. Its report contains message IDs, proposed Project IDs, and reasons when there is no unique match.
It leaves mail and Projects untouched. Review each proposal in Navigator and confirm each filing individually.

Set `NAVIGATOR_INBOX_CLARK_WA_RECEIPT_SENDER` to the verified Clark County Superior Court receipt sender on the web
service to recognize its e-filing receipts. Navigator reads the docket number from the attachment filenames and looks
for one open Project with the matching Case. An interactive preview with no unique Case match limits the classifier to
Washington Projects.

Set `NAVIGATOR_INBOX_WASHOE_EFLEX_SENDER` to the verified Washoe County eFlex sender. The rule reads the docket number
from the last subject field or the notice's `RE:` line and looks for an open Nevada Project with that Case in the Second
Judicial District Court. Conflicting numbers never decide a Case match.

Set `NAVIGATOR_INBOX_ODYSSEY_EFILING_SENDER` to the verified Odyssey e-filing sender. Navigator reads California or
Nevada from the notice's provider link or disclaimer, and the court from Filing Details. When the state is known and the
court is unmapped, the decision log records `court=unmapped` and only the state's Projects are offered to the
classifier.

If the jurisdiction has no eligible open Projects, the message stays in the Inbox with `no_project_in_jurisdiction` and
the classifier receives no request.

CM/ECF notices from the registered Northern District of California and Delaware bankruptcy mailboxes use the NEF parser.
Navigator tags the federal court and its state, and matches the docket number without the judge's initials. Confirm a
matched message to file it through the usual NEF workflow. Set `NAVIGATOR_INBOX_PACER_ACCOUNT_SENDER` to the verified
PACER account-notice sender. Set `NAVIGATOR_INBOX_PACER_ADMIN_PROJECTS` to a JSON object mapping each receiving Firm
UUID to its administrative Project UUID. A recognized account notice with no valid administrative Project stays in the
Inbox without a classifier request.

Known court notices use the sender and Case before considering a classifier. Other messages use participant addresses,
followed by the classifier if needed.

Add `--explain` to print the decision-tree steps that ran for each message. Each step also writes one `inbox triage
step` log inside the message's `inbox triage` span. The log carries `message_id`, `step`, `triage_method`, `outcome`,
`reason`, `project_id`, `jurisdiction`, `court`, `court_state`, `sender_rule`, and `jev_options`, so a log query can
count outcomes by jurisdiction and court and join a message's steps by trace ID. `jurisdiction` and `court` read
`unknown` until a court rule tags them. `jev_options` counts the choices offered to the classifier, or reads zero if the
classifier received no question. No step log carries a sender address, subject, or case number.

## Testing

`server/tests/twilio_summary.rs` exercises intake and the DBOS workflow against synthetic PostgreSQL data and local
provider doubles. The worker's tests cover sender approval, provider outcomes, and recovery. The KIND release gate
checks DBOS workflow continuity across an application restart.

## Live Vertex

The deterministic suite never calls Vertex. A live smoke needs staging-scoped credentials and model entitlement; without
them the live result is a cloud-readiness blocker, not a pass.
