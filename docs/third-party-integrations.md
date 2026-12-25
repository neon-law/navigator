# Third-party integrations — one provider attachment per deployment

Neon Law Navigator talks to a handful of external services. They fall into two kinds:

- **Binding vendors** perform real, billable, or legally binding actions on the firm's behalf — DocuSign for
  e-signature, Stripe for invoicing and collections. Every cloud deployment receives its own provider attachment and
  credentials. Staging attachments point only at vendor sandboxes; production attachments point only at live accounts. A
  vendor tenant may contain more than one attachment when that is the provider's native isolation seam, but keys, users,
  webhooks, and data partitions are never copied between deployments.
- **Platform services** are the cloud infrastructure the app runs on — durable execution, object storage, the database,
  identity, the agent-router LLM, and outbound/inbound email. They follow the same deployment boundary: one database,
  bucket set, OAuth client pair, PostgreSQL database, mail credential, and webhook configuration per deployment.

The [full catalog](#current-integrations) below lists every external service the application code itself dials. Purely
operational layers that sit *above* the env-var interface — the SOPS-encrypted `deployments/` tree (secret values),
DNSimple (DNS) — are deliberately out of scope here: they are not code dependencies, and a fork can swap them freely.

Clio and Dropbox files use manual export and import. For a [signed retainer][retainer-import], the reviewing lawyer
records verification in Navigator against the exact filed Onboarding PDF.

[retainer-import]: project-repositories.md#import-a-completed-clio-or-dropbox-sign-retainer

## Why one attachment per deployment

- **No legal or financial weight in dev.** A test envelope or a draft invoice created against the sandbox account is not
  a binding signature or a real ledger entry. A leaked dev key cannot mint a production signature request.
- **Clean books and clean signers.** Test data stays out of the real accounting ledger and off real signers' inboxes.
- **Fault isolation.** Rotating or revoking one deployment's credential cannot take down another site.
- **Self-testable forks.** An OSS adopter can stand up their own sandbox account and exercise the full flow without
  touching a real account or paying for live API calls.

## Deployment selector and credential separation

The narrow deployment selector is exact: `NAVIGATOR_ENVIRONMENT=dev` selects the one development profile, which local
KIND uses, while exact `production`, empty, or unset selects production, which every hosted deployment uses. `staging`,
`test`, mixed case, whitespace, and every other nonempty value fail configuration parsing. It controls infrastructure
safety checks only.

- `.env` holds the **sandbox** credentials and is auto-loaded on startup, so local dev and `cargo test` run against the
  vendor sandbox by default.
- `.env.production` holds the **production** credentials. It is gitignored by the `.env.*` rule and never committed. To
  run against production locally, source it over the defaults before launching the binary:

  ```bash
  set -a; source .env.production; set +a
  ```

Both sources use the same application variable names (`DOCUSIGN_*`, `STRIPE_*`, …). The operator also sets
`NAVIGATOR_CREDENTIAL_ENVIRONMENT` to `dev` or `production`; startup rejects a mismatch. Each deployment receives its
own set from its own namespaced Kubernetes Secret; no two deployments share one.

## Firm-owned integration credentials

Notion and other Firm integrations are not deployment-wide credentials. A Firm's Admin DRI writes a typed provider
secret at `/app/admin/firms/{id}` (the **Integration secrets** section — create, replace/rotate, and revoke; a value is
never shown again after it is submitted) through the Navigator secret boundary (`store::firm_secrets`); the value is
envelope-encrypted with the dedicated runtime KMS key and is never returned in JSON, logs, traces, or durable payloads.
The resolver selects the credential from the Project's `firm_id`, so a Project cannot fall back to another Firm or to a
deployment environment variable. Owner may view the same page's metadata (kind, status, version, last-updated) and
appoints the DRI, but Owner is not a secret writer — `ManageIntegrationSecrets` admits only the Firm's own Admin DRI,
which an Owner may itself be.

Slack is connected **once per Firm**. The Firm's `slack_bot_token` is the one bot every Project in that Firm uses:
`navigator project setup` creates or adopts the Project's private channel with it, the main-push notice a Project
repository's `cd` posts goes through it, and the Nightly Project Update repairs membership and writes the channel canvas
with it. Each pull request in a Project repository keeps one message in that channel: `project-gate.yml` posts it on the
first run and edits it in place on every later run, merge, or close, listing the Pointers it files and calling out each
one it makes `visibility: client` as a client release. Each Task created, completed, reopened, cancelled, or
rescheduled, and each Deadline created, updated, rescheduled, completed, cancelled, or reopened, posts one message there
naming the change, the title, the date or start time with its time zone, the assignee, and a link to the record. A
change made on a mirrored Project Calendar event reaches the channel as the Deadline or Task change it becomes. The post
follows the change from any surface and never blocks it; a Project with no recorded channel posts nothing, and the
notice's DBOS outcome records why. A closed or archived Project's channel is archived, never deleted, because its
history is part of the matter's record, and a reopened Project's channel is unarchived: `POST
/app/api/projects/{id}/lifecycle` does it right after the status changes, `POST /app/api/integrations/slack/lifecycle`
does it for one Project or for every Project the caller may use (`all`), with `dry_run` to list what it would change,
and the Nightly Project Update repeats it as the backstop. Each change is logged against the Project. The channel is
named from the Project code by environment — `navigator-<code>` in production, `staging-<code>` on a simulated-matters
deployment — and a channel found under its recorded id but another name is renamed back. Opening a Project in a Firm
that has connected Slack needs no further Slack step; a Project whose Firm has not stored the token reports
`credential_missing`, and the worker refuses to post rather than borrowing another token.

A participating lawyer can post approved note text with this command.

```bash
navigator project communication slack-note --request-id <uuid> --body-file <path>
```

Navigator verifies the Project's recorded private channel and returns the Slack message timestamp and permalink. Retry
the same note with the same ID and file. The Firm bot needs private-channel history access for readback. An
administrator can preview archiving a closed Project's recorded channel with `navigator project surfaces archive <code>
--slack --dry-run`. A current active Project reference protects the channel.

`hudson dev slack-simulator` serves a disposable fixture on loopback and prints its origin. Its `/api` prefix implements
synthetic Slack Web API calls. Read captured messages at `/_fixture/messages` with the synthetic `ci-harness` bearer.
Point a development harness at the fixture by setting `SLACK_API_BASE_URL` to the printed origin plus `/api`.

### Outbound Voice calls

`navigator project communication call-preview` checks the lawyer's phone, destination and recording choice.
`navigator project communication call --request-id <uuid> --to <number>` uses the Brand's uniquely registered Voice
number and its owning Firm's credential. Twilio rings the participating lawyer before dialing the destination. The
Communication keeps the request and its signed terminal receipt. Reusing the same request ID reads the saved result
instead of placing another call. The `--record` option requires `--confirm-consent` from the lawyer for all parties.

### Scheduled Slack notifications

A Firm with a Slack bot has notification controls in **Firm → Integrations**. Its Owner or Admin DRI can switch the
Nightly Project Update's private posts on or off. The workflow continues to reconcile channels, membership, calendars,
repositories, and canvases. The Firm that owns the deployment's reporting channel can also enable NotationReset and
ProfitDigest posts. Those two reports start off. The ProfitDigest post covers the receiving Firm. The switches govern
Slack delivery. They take effect on future deliveries without restarting a worker.

Slack channel members can select **Just mentions** for their own notifications. Navigator creates each Project channel
as private and uses direct mentions on the nightly post only when a Task is due today or a Deadline is due within 24
hours.

### Deployment Slack app

Every Slack call goes through one port, `workflows::SlackBot`, whose only live adapter is a Firm's own bot: its
`slack_bot_token` [Firm Integration Secret](glossary/firm-integration-secret.md), unsealed with
`NAVIGATOR_RUNTIME_KMS_KEY` when a call needs it. There is no deployment-wide token or incoming webhook. Work with no
Firm in context — the finance, messages, and ops channels — posts as the deployment's Slack Firm: `SLACK_FIRM_ID`, or
the Firm wearing Neon when unset. A deployment without a runtime KMS key captures those notices instead of posting them.
Internal ops notices (Heartbeat, BillingCanary, BillingDigest) post to `SLACK_OPS_CHANNEL_ID`.

In [Slack Your Apps](https://api.slack.com/apps), open the workspace app used by the deployment. Under **OAuth &
Permissions**, add scopes to **Bot Token Scopes**. Reinstall the app in its workspace to grant the updated scopes. If
Slack issues a different bot token, the Firm's Admin DRI can store it from standard input with the Navigator CLI. Use
the host for the selected deployment.

```sh
pbpaste | navigator site firm secret set --firm example --host staging.example.test --provider slack
navigator site firm secret list --firm example --host staging.example.test --provider slack
```

The list command shows the active version, update time, and whether runtime encryption is configured.

Use `secret delete` with the same selectors to revoke the Firm's stored token in Navigator.

Invite the bot only to the channels its jobs use. The [Linear backlog digest](dbos-durability.md#linear-backlog) uses
`chat:write` to post and `groups:history` to look up delivery receipts in its private channel. Slack grants that history
scope for private channels the bot belongs to. Verify the deployed token with `auth.test` and `conversations.history`
against the destination. Record only the result, without storing the token or messages.

### Deadline completion from Slack

The **Mark complete** button in a Deadline reminder posts to `/integrations/slack/interactivity`. Enable **Interactivity
& Shortcuts** and use `https://<host>/integrations/slack/interactivity` as the Request URL. Store the **Signing Secret**
as the Firm's `slack_signing_secret` [integration secret](glossary/firm-integration-secret.md). The callback verifies
the signature and resolves the Slack member to a currently admitted lawyer with firm-side participation on the Project.
Without the secret the button is inert: the door answers the click with `409 interactivity_not_configured` and the
Deadline is untouched.

When the Firm applies a private access policy to `/app`, set `NAVIGATOR_SLACK_CALLBACK_HOST` to a separate public
hostname in the deployment record. Point its DNS at the deployment gateway. Navigator provisions its TLS certificate and
exposes only the signed callback on that hostname. After the certificate is active, save the new HTTPS Request URL in
Slack and verify a synthetic Deadline click before enforcing private access. For a hostname change, prepare a separate
GKE ManagedCertificate and set `NAVIGATOR_SLACK_CALLBACK_CERTIFICATE` to its resource name in the deployment record.
Keep the current certificate until the replacement is active.

See [Slack's private channel history scope](https://docs.slack.dev/reference/scopes/groups.history/) and [deployment
secret management](deployment-secrets.md#the-published-record).

The runtime KMS coordinate is `NAVIGATOR_RUNTIME_KMS_KEY`. It must name a dedicated runtime key, never the deployment
configuration key. Staging manifests and operator documentation may describe the workload permission; this repository
does not apply IAM or write cloud state. Provider clients receive a resolved credential through an injected trait and
tests use fakes, so local verification needs no live provider account.

`NAVIGATOR_RUNTIME_KMS_KEY` is supplied by the deployment secret. The key also seals Brand social account tokens. An
authorized Firm administrator records the private Notion Projects database UUID in
`integrations.notion.projects_database_id` on each target host:

```bash
navigator assumptions --firm <firm-id> --host <host> set integrations.notion.projects_database_id \
  --value '"<database-uuid>"' --reason "Select the Firm's private Projects database"
navigator assumptions --firm <firm-id> --host <host> show integrations.notion.projects_database_id
```

The setting takes a database UUID. Save the JSON string `""` to clear it. The stored value shows the selection.
`navigator project setup <code> --host <host>` verifies provider access and the `Project code` title property before a
Notion write. Each operation reads the current selection and the owning Firm's credential. An inaccessible,
unconfigured, or incompatible destination stops provisioning. An existing page outside the selected database, a
duplicate code, or a moved or archived page is reported for review. Notion manages page sharing and manual fields.

### The Firm integration doors

The consolidated setup command is the CLI client for these admin-tier provider doors:

| Command | Door |
| --- | --- |
| `navigator project setup <code>` / `--all` | Authenticated Drive, GitHub, Slack, calendar, and Notion doors |
| `navigator project deadline sync` | Authenticated calendar deadline-mirror door |

They carry their own noun rather than nesting under `projects`, for the reason `project-surfaces` does: the `projects`
policy rule admits any authenticated caller several segments deep, so a provisioning path nested there would be
policy-reachable by a client even though the handler refuses one. The tier matches `project-surfaces` too — creating or
adopting a Project's external resources is one kind of act — and `--all` sweeps only the Projects visible to the calling
login, never every row in the deployment.

See [`project-repositories.md`](project-repositories.md#existing-project-setup) for the credential prerequisite, the
full outcome vocabulary, and how the CLI's exit code follows the typed outcome rather than the HTTP status.

`navigator project deadline sync` exits `2` when the owning Firm has no Workspace calendar owner. The message names the
Firm and points to Firm Settings. Choose an owner before retrying. A provider refusal or transient failure exits `1`.

Each integration sweep response is one outcome slug per Project and nothing else. No page id, no channel id, no provider
URL: those are the Firm-private coordinates this boundary exists to keep on the firm side, and they are recorded on the
Project row for the surfaces entitled to read them. Setup reports `created` or `adopted` for provider resources and
`created` or `present` for Drive and GitHub. A deployment missing part of a provider's runtime reports
`runtime_not_configured` with a `detail` naming the missing variable and the operator step that supplies it, and never
falls back to a deployment-wide token; a Project can access only credentials its Firm wrote.

### Provisioning the integration runtime

Standing up a Firm on a deployment includes its integration runtime. Each provider door reads deployment configuration
first and a Firm credential second; until the first exists, the door reports `runtime_not_configured` and its `detail`
names the gap.

- **Notion and Slack** need `NAVIGATOR_RUNTIME_KMS_KEY` in `secrets.enc.yaml`. Set the Firm's Notion database on the
  target host using the command above. The operator creates the runtime key and grants the runtime service account
  `roles/cloudkms.cryptoKeyEncrypterDecrypter` on it through Workload Identity. A pod with no application-default
  credential for the key reports that gap instead.
- **Calendar** uses Google Workspace delegation. An Owner can select the shared Calendar mailbox independently of the
  Firm's mail suite with `navigator site firm calendar-owner <slug> --owner <mailbox>`. Guieb & Shook can bootstrap the
  choice from the deployment's `NAVIGATOR_CALENDAR_NEON_LAW_OWNER` coordinate until an Owner saves it. Navigator names
  new calendars `staging-<project-code>` on staging and `<project-code>` on production. It checks the environment marker
  before adoption. Verify ownership and environment before migrating existing Calendar IDs. Workspace Admin grants the
  deployment's Drive service-account client ID the `https://www.googleapis.com/auth/calendar` scope; Attorney Calendar
  reads also need `https://www.googleapis.com/auth/calendar.freebusy` and
  `https://www.googleapis.com/auth/calendar.readonly`, and a missing one reads as `Insufficient scope`. The web workload
  signs delegation through Workload Identity and the Token Creator grant from `ops gcp setup`.
- **Contacts** ([Member Contacts](glossary/member-contacts.md)) uses Drive delegation and acts as each firm member.
  `hudson ops gcp setup` enables the Calendar and People APIs. In Workspace Admin, add the Contacts scope
  (`https://www.googleapis.com/auth/contacts`) to the deployment service account's existing delegation scopes. Test with
  a synthetic Project and a dedicated staging member mailbox. Set `NAVIGATOR_DBOS_MEMBER_CONTACTS_ENABLED=true` in the
  deployment row to reconcile every six hours. Give each member book a single deployment as its writer so one deployment
  cannot remove contacts managed by another.

After setting the values, apply and restart the deployment:

```bash
hudson ops secrets apply --deployment <row> --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --dry-run
hudson ops secrets apply --deployment <row> --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR"
hudson ops ship --deployment <row> --deployments-dir "$NAVIGATOR_DEPLOYMENTS_DIR" --restart-only
```

Then the Firm's Admin DRI stores its `notion_token` and `slack_bot_token` (see [Firm-owned integration
credentials](#firm-owned-integration-credentials)), and `navigator project setup <code>` reports `created` or `adopted`
for each provider. [`deployment-secrets.md`](deployment-secrets.md#brand-social-accounts-and-runtime-kms) covers
creating the runtime key and entering secret values.

The Slack ensure door invites nobody — the adapter takes only provider-issued member ids, Navigator stores none, and it
will not turn a participation row or an email address into an invite, so the Firm's own Slack membership governs who
joins. The setup command retries each resource independently and exits nonzero for any required failure.

The persistent staging deployment (`NAVIGATOR_ENVIRONMENT=production` and `NAVIGATOR_SIMULATED_MATTERS=true`) appends a
final `from Staging` line to every outbound Slack body: ops notices, the per-Project bot, and Firm-private
`chat.postMessage` calls. Production omits the staging label. Local KIND is `dev` and does not. GitHub Actions deploy
narration is a workflow secret, not this runtime path.

Inbound summary matching reads `NAVIGATOR_SUMMARY_ENVELOPE_RECIPIENTS` from the deployment config (comma-separated SMTP
envelope recipients). Set it to the final recipient SendGrid receives after any Google Workspace routing rewrite
(normally the Parse intake address), not the visible `To:` header or original support mailbox. There is no compiled
default. Unset leaves the signed summary lane off; a present blank value fails boot. The lane is enabled only by
`NAVIGATOR_SUMMARY_ENABLED=true`, which also requires SendGrid's signed Inbound Parse public key, a Slack channel, and
Vertex AI access for the runtime service account. DBOS runs the summary workflow inside the web process.

Texts enter the Firm Inbox through the Twilio number's "A message comes in" webhook (HTTP POST) at
`https://<NAVIGATOR_PUBLIC_HOST>/webhook/twilio/sms`. Set `NAVIGATOR_SMS_NUMBER` in E.164 format and put
`TWILIO_AUTH_TOKEN` in the deployment Secret. Navigator verifies `X-Twilio-Signature` against the configured URL,
resolves the registered receiving Brand's owning Firm, and saves one Message per `MessageSid`. The optional summary lane
also archives a `text/plain` receipt under `sms:<number>` and starts `EmailSummary`. Attachments stay in Twilio; the
Inbox and summary record their count. Inbox intake works when summaries are disabled. An unset number keeps the route
off; a configured number without an auth token or public host fails boot.

Authorized Project participants can reply through the same receiving number when `TWILIO_ACCOUNT_SID` is also
configured; a configured number makes `ops ship` require it. The Owner, or an Admin who may manage Brand content, can
also start a text to a new number from `/app/inbox` ("New text") and reply to any text conversation there. New text
dispatches the submitted Message and shows failures or unconfirmed sends in its thread. Live sends require a production
deployment with simulated matters disabled. A deployment on simulated matters (persistent staging) texts only the
numbers in the `NAVIGATOR_SMS_TEST_RECIPIENTS` secret, so a test never reaches a real person. Twilio acceptance stores
the provider SID; signed callbacks at `/webhook/twilio/status` update delivery on that Message. Unknown sends are not
retransmitted automatically. Operators must complete Twilio's applicable sender registration before enabling replies. A
text whose number matches a Person's recorded phone (digits only, ignoring a leading US `1`) shows that Person and their
role in the Inbox. Owners and Admins can open the linked Person record from the reading pane or full thread. An
authorized viewer can link an unknown number there by entering the Person's primary email or alias. A phone is an
address, not proof of identity, and grants nothing.

### The shared voice line

A receiving number answers calls with its [Call Script](glossary/call-script.md). Callers to +1 510 800 2090, the voice
line several Brands share, hear this menu:

| Key | Brand | What happens |
| --- | --- | --- |
| 1 | Guieb & Shook | Connects to +1 929 679 6909, which answers with its own menu |
| 2 | Daybridge Divorce | Rings the forwarding phone, then takes a message |
| 3 | Vesta Estate Planning | Rings the forwarding phone, then takes a message |
| 4 | Cinch Compliance | Takes a message |
| 5 | Abhaya Immigration | Takes a message |
| 6 | Signals | Takes a message |

A caller who presses nothing hears the menu twice and then leaves a message. The person who picks up a forwarded call
hears the Brand's name and presses 1 to accept, so a cell phone's own voicemail never takes the call.

[`deploy/twilio/shared-line.js`](../deploy/twilio/shared-line.js) is the source of the menu. It runs as the protected
Twilio Function `/shared-line` in the `office-line` service. The same service holds `/ivr`, which answers +1 929 679
6909 and records and emails the messages for both lines. To change the menu:

1. Change `shared-line.js` and the table above in one pull request.
2. In the Twilio console, open **Functions & assets**, **Services**, **office-line**. Paste the file over `/shared-line`
   and save it.
3. Keep the forwarding phone in the service's `SHARED_LINE_FORWARD_TO` environment variable, never in this repository.
4. Select **Deploy all**. The number's voice configuration already names `/shared-line`.
5. Call the line and press each key.

### A line run by a Studio Flow

`hudson ops call-script` manages the Call Script of a number answered by a Twilio Studio Flow. It refuses a number
answered by a Function, such as the shared voice line. Run it with `TWILIO_ACCOUNT_SID` and `TWILIO_AUTH_TOKEN` in the
environment, or pass `--project-id <gcp-project>` to read both from that deployment's Secret Manager for the one run, in
memory, with nothing written to disk:

```bash
hudson ops call-script \
  --number +15555550100 \
  --greeting "Hello, you have reached Example Law." \
  --extension "702=Aries Example=+15555550142" \
  --fallback "Please email support at example dot com. Goodbye."
```

The command prints `UNCHANGED` when the published Flow already runs the script and `UPDATE` when it differs; add
`--apply` to publish a new revision. Repeat `--extension` for each person. A caller keys the digits and the pound key to
be forwarded; silence or any other entry hears the fallback. The number must already point at a Studio Flow: the command
edits that Flow and never repoints a number.

Inbound Slack notices retain their state and receipt on Message. The configured messages channel belongs to the
deployment's Slack Firm (`SLACK_FIRM_ID`, or the Firm wearing Neon when unset). The scheduled reconciler recovers
pending notices and checks ambiguous sends against a bounded `conversations.history` read. This requires the channel's
history scope; an absent correlation or missing scope leaves the notice unknown without posting again.

Normal staging requires real non-production SendGrid and DocuSign demo configuration. Each cloud deployment uses the
matching attachment row described in [`provider-environment-parity.md`](provider-environment-parity.md). Only the
explicit `NAVIGATOR_CI_HARNESS=1` staging test surface may use in-process fakes; production rejects that flag.

## Stale Slack and Notion references

Project links require an active connection on the owning Firm. An authorized Firm administrator can detach stale
references with this command.

```bash
navigator site firm quarantine-project-resource <project-code> <slack|notion> --host <host>
```

The command changes one Project and one provider. It records the actor in the Project's Relationship Log without copying
provider coordinates into the entry. It leaves remote channels and pages untouched. A repeat reports that no references
remain.

## Current integrations

| Service | Purpose | Kind | Env prefix |
| --- | --- | --- | --- |
| DocuSign | E-signature | binding | `DOCUSIGN_*` |
| Stripe | Invoicing and collections | binding | `STRIPE_*` |
| Notion | Project pages, meeting transcripts, Calendar booking, firm planning | firm-owned | resolved by `firm_id` |
| Slack | Firm-private Project channels and mechanism notices | firm-owned | resolved by `firm_id` |
| Google Cloud | Storage, OIDC, archive | platform | `NAVIGATOR_*`, `GOOGLE_OAUTH_*` |
| Vertex AI | A2A agent-router LLM (Gemini Flash in prod) | platform | `NAVIGATOR_GCP_*` |
| SendGrid | Outbound + inbound email | platform | `SENDGRID_*` |

Notes:

- **Firm-owned journal.** Navigator stores authoritative Journal Entries in PostgreSQL. Mercury reads fetch only
  explicitly selected operating-account transactions and attachments. Other banks, including Bank of Montreal IOLTA
  accounts, use provider-neutral entries and statement evidence. Navigator initiates no payments or transfers. See [Firm
  journal](firm-journal.md).
- **Google Cloud is several spec-compliant touchpoints, not one SDK.** Object storage goes through the `cloud`
  crate's `StorageService` trait (GCS in prod, SeaweedFS in dev). PostgreSQL stores application data. Google Identity
  validates OIDC against `GOOGLE_OAUTH_*`, and Drive REST v3 imports files. See [`cloud/README.md`](../cloud/README.md)
  for the resource map.
- **Assistant Chat uses the configured Claude model on Vertex AI.** Set `NAVIGATOR_GCP_PROJECT_ID` and
  `NAVIGATOR_CLAUDE_CHAT_MODEL` to enable it. `NAVIGATOR_CLAUDE_CHAT_LOCATION` defaults to `global`. The assistant's
  read-only tools resolve the public Navigator glossary. Without that model configuration, the page records an explicit
  unconfigured reply.
- **Contract review is a second, independent Vertex AI consumer.** `portal::contract_review::GeminiContractReviewer`
  drives the lawyer-review gate's `analysis__contract_deviations` step with its own model
  (`NAVIGATOR_CONTRACT_REVIEW_MODEL`, default a GA Gemini 3.x Flash-tier model) on the shared `NAVIGATOR_GCP_PROJECT_ID`
  / `NAVIGATOR_GCP_LOCATION` coordinates; unconfigured, it falls back to the deterministic `StubContractReviewer` (KIND,
  OSS forks). It migrated off `gemini-2.5-flash` ahead of Vertex's Gemini 2.5 retirement (public retirement 2026-10-20,
  shutdown 2027-03-31). At published Vertex rates (confirm before relying on for budgeting): 2.5 Flash was `$0.30` / M
  input tokens and `$2.50` / M output tokens; the 3.5 Flash tier this reviewer now defaults to is `$1.50` / M input
  tokens and `$9.00` / M output tokens — roughly 3-5x, because it is the full (non-Lite) tier, not the cheaper Lite tier
  `cloud::DEFAULT_GEMINI_SUMMARY_MODEL` uses for email summaries. Gemini 3.x Flash-tier models are served only from the
  `global` location, not a region — a deployment that pins `NAVIGATOR_GCP_LOCATION` to a region for its other GCP
  resources (buckets, cluster) must override it to `global` for this reviewer to reach the new default model.

When you add a vendor, define its provider-native staging and production seams, give each cloud deployment a separately
revocable attachment, add a `<VENDOR>_*` block to `.env.example`, and document a real smoke test. Local development may
use a sandbox credential in `.env`; a cloud credential belongs only in its deployment's `secrets.enc.yaml`. A platform
service also needs a stub/local equivalent (SeaweedFS, the in-cluster store, the `NullRouter`) so a fresh checkout boots
and self-tests without a cloud account.

## What Notion holds

Notion is the Firm's own workspace, kept for its meeting transcription and Calendar. Each page belongs to exactly one
zone, and material never crosses from a matter zone into a planning page:

| Zone | Holds | Never holds |
| --- | --- | --- |
| Project private page | the matter's notes, transcripts, research | other matters, credentials, filed documents |
| Project shared page | what the lawyer chose to show that client | anything firm-only |
| Firm planning pages | marketing plans, campaign research, glossary copy | client names, matter codes or material |

- **File each matter meeting through its private Project page.** Link the source meeting in the Project's filtered
  Meetings view and verify the meeting entry's sharing separately. Record affirmative client opt-in and the other
  participants' consent before recording or transcribing. Link the authorized transcript in the existing meeting entry.
  For missing or unclear consent, keep permitted written notes and ask the responsible lawyer to review any recording
  already made. Unattributed meetings wait in the Firm's private meeting intake.
- **Check transcript coverage.** Compare completed, consented meetings with their source transcripts. Flag a missing or
  inaccessible transcript for the lawyer and reuse the existing meeting entry on retry.
- **Use transcripts as attributed evidence.** In agent work, identify the dated meeting, distinguish participants'
  statements from inference, and cross-check operative dates, agreements, and instructions in the Project record before
  acting. Keep transcripts and private links within their authorized Project audience.
- **Signed, filed, and generated documents are Navigator Assets**, not Notion attachments. The private page may link
  to an Asset; it is not the record.
- **The public Calendar booking link is a public firm fact.** It may appear in locale copy; private calendars, event
  details, and attendee lists may not.
- **Nothing in Notion is copied into Git.** Page URLs, page ids, database names, and transcript text stay out of
  tracked files, commits, PRs, and fixtures, under [public contributor safety](public-contributor-safety.md). Test
  fixtures use synthetic page URLs.

Set the Firm assumption `integrations.notion.meetings_database_id` to its private meetings database UUID. Share that
database and the related Projects database with the Firm's Notion integration. Each meeting has a rich-text `Project
code`, a single `Project` relation to the private Project page, a `Meeting name` title and a `Date`. The lawyer's
Communications tab imports matching meetings. A mismatched relation stops the import. A missing meeting date uses the
page creation time. Reimport refreshes the private title and edit timestamp by Notion page ID. Notion controls access to
the source notes, transcript and recording.

The lawyer can publish a separately written summary on the client matter page. The CLI provides the same operations
through `navigator project communication import-meetings` and `share-summary <meeting-id> --body-file <file>`. The
meeting ID for sharing is the Navigator Communication ID returned by `navigator project communication list`.

## Not in this catalog — and why

A few external-looking things are deliberately absent. They are not third-party SaaS vendors, so the per-environment
account convention does not apply to them:

- **Authorization policy** is compiled into the Navigator web process with the Rust-native Regorus interpreter. It is
  application code, not a vendor account or separately operated service. See [`rego-policy.md`](rego-policy.md).
- **OIDC identity is already the Google Cloud row.** In production, sign-in is **Google Identity** (validated against
  `GOOGLE_OAUTH_*`) — counted under Google Cloud above, not as a separate vendor. **Rauthy** is its **non-production
  stand-in** for KIND. SeaweedFS supplies object storage in KIND. Both development and deployments use PostgreSQL.
- **The `deployments/` tree and DNSimple** sit *above* the env-var interface — the repository holds each deployment's
  coordinates and SOPS-encrypted secret *values* (the app reads plain env vars; see
  [`deployment-secrets.md`](deployment-secrets.md)), DNSimple holds DNS records. Neither is a code dependency, and a
  fork can swap both freely.

## Rotating Firm credentials from the CLI

The Firm's Admin DRI rotates a [Firm Integration Secret](glossary/firm-integration-secret.md) from a logged-in Navigator
CLI by piping the value into the command. Each version records the actor and time.

```sh
pbpaste | navigator site firm secret set --firm example --provider stripe --account nevada --kind secret --mode sandbox
```

For Stripe, choose `nevada`, `california`, `washington`, or `operating` and `publishable` or `secret`. Staging accepts
sandbox keys. Production with real matters accepts live keys. The `secret` kind accepts standard and restricted server
keys in the selected mode. Grant a restricted key the access listed under [Restricted key
permissions](stripe-billing.md#restricted-key-permissions) and nothing else. See [Stripe restricted API
keys](https://docs.stripe.com/keys#limit-access). Use `navigator site firm secret list --firm example` to see key
metadata, and `secret delete` with the same selectors to revoke the stored credential.

A Notion token is set the same way. Select the Firm and deployment explicitly; the command checks runtime encryption
before reading the value.

```sh
pbpaste | navigator site firm secret set --firm example --host staging.example.test --provider notion
navigator site firm secret list --firm example --host staging.example.test --provider notion
```

Notion status includes the active version and update time, and whether the deployment has runtime encryption configured.
It returns metadata only.

## Related

- `.env.example` — the canonical per-variable reference; this convention is stated in its top "Conventions" block.
  [`oss-install.md`](oss-install.md) — the install walkthrough's env-configuration step.
  [`env-driven-devx.md`](env-driven-devx.md) — the broader "one config surface, three audiences" env philosophy.
