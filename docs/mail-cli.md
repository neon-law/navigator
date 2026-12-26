# Mail CLI

Application work belongs in `navigator`; `hudson` operates deployments and local development. Filing inbound attachments
is `navigator site mail file`. Mail drafting reads the signed-in attorney's signature through the authenticated site
API. Signed-packet checks share PDF helpers and need no database credentials.

`navigator mail setup|login|search|read|draft|file|parse|save|attachments|disposition-report` uses the Firm's Mail
Provider. Existing Firms use Gmail by default. Search and read use Gmail's read endpoints; draft creates or updates an
unsent Gmail draft. The CLI has no message-send, reply-send, or forward operation. Filing records each message as a
Project-scoped Communication. Gmail `file` files non-draft messages and their attachments as internal documents; `read`
prints their names and marks them as not downloaded. `parse` files one message the same way — a Gmail web-URL message, a
local .eml, or a local file through the document-upload lane — and `save` writes a message's .eml copy under the
checkout's git-ignored `mail/` folder. `attachments` writes a message's attachments into a directory. Filing and
exporting use Gmail reads; draft commands save unsent drafts.

From a Project checkout, run `navigator mail route` for the Project's live Firm Mail Provider, mailbox, and draft
interface. Outside a checkout, pass `--project <code> --host <host>`. For Gmail, the route uses the signed-in Lawyer DRI
or the sole Lawyer DRI, preferring that Person's attorney email and falling back to their primary email. If neither rule
identifies a Lawyer DRI, the route uses the signed-in Person's enrolled mailbox. Outlook uses the signed-in Person's
enrolled mailbox. The route follows the settings of the Firm that owns the Project.

Agents use the Gmail connector for Gmail mailbox actions and the designated Outlook mailbox for Microsoft 365. Navigator
files the original into the Project. Compose and edit leave the message in Drafts for the lawyer.

Parsing a saved `.eml` in its Project checkout writes a pointer for the message and one for each attachment in the same
directory under `blobs/mail/`. Each attachment uses the message's date and the original filename in the
`YYYY.MM.DD_name.ext` convention. Attachments with the same normalized name receive distinct suffixes. Each pointer
records the calendar date from the message's Date header in `evidence.dated_at` and, when available, the Gmail thread ID
in `evidence.source`.

An attachment is a file the message does not show in its body, so a logo or signature image stays in the original. Each
attachment's pointer names the message and the original filename in `evidence:`. When a document with the same SHA-256
is already on the Project, the message links to it and no second document is created. Pass `--no-attachments` to file
the message alone.

`navigator mail backfill --dry-run` lists the attachments of messages saved under `mail/` that are not on file, and
`navigator mail backfill` files them. `navigator project gate --check` warns about each one. The site then transcribes
each scanned PDF or image, as [Document index](document-index.md#how-a-document-is-read) describes.

The CLI reads the refresh token from the macOS Keychain item whose service is
`com.neonlaw.navigator.gmail.refresh-token` and whose account is the configured Gmail address. It exchanges that token
at Google's token endpoint using the configured OAuth client id, plus the client secret when one is stored. The macOS
Security framework reads and writes both items. `navigator mail login` mints the token. Deployment requires a
signed-app/Keychain ACL threat model and a managed-host test.

## Outlook mail

### Register the Firm's Outlook app

1. In the Microsoft Entra admin center, open **App registrations** and create one app for accounts in the Firm's
   directory only. Under **Authentication**, add **Mobile and desktop applications** and register `http://localhost` as
   the loopback redirect for this public client. Use the directory (tenant) ID and application (client) ID from the
   app's overview. [Microsoft app registration guide][entra-app-registration]
2. Under **API permissions**, configure the Microsoft Graph delegated scopes `Mail.ReadWrite`, `User.Read`, and
   `offline_access`. Leave `Mail.Send` and application permissions ungranted. Have the Firm's Microsoft 365
   administrator review these scopes and select **Grant admin consent** for the tenant. [Admin consent][entra-consent]
3. A Navigator Firm Owner or Admin selects Outlook using the two IDs.

   ```bash
   navigator site firm mail-provider <firm> outlook --tenant-id <tenant> --client-id <application> --host <host>
   ```

`Mail.ReadWrite` lets an app read, create, update, move, and delete messages in the signed-in user's mailbox, including
messages outside Drafts. Sending requires a separate Graph permission. The lawyer reviews and sends drafts in Outlook.
[Microsoft Graph permission reference](https://learn.microsoft.com/en-us/graph/permissions-reference#mailreadwrite)

[entra-app-registration]: <https://learn.microsoft.com/en-us/graph/auth-register-app-v2>
[entra-consent]: <https://learn.microsoft.com/en-us/entra/identity/enterprise-apps/grant-admin-consent>

### Sign in on the lawyer's Mac

Run these commands from an interactive terminal on the lawyer's Mac after signing in to Navigator. Choose the enrolled
mailbox in the browser.

```bash
navigator mail login --host <host>
navigator mail setup --host <host>
```

Navigator verifies the Graph mailbox against the signed-in Person's enrolled address before storing a refresh credential
or opening mail. Credentials are separate by Firm, tenant, application, and mailbox. The selected mail provider is
independent of the Firm's calendar provider.

The Project manifest or sole Navigator login selects the deployment. Set `NAVIGATOR_MAIL_HOST` to select a different
logged-in deployment for mailbox commands.

```bash
navigator mail inbox-preview --limit 20
navigator mail search 'subject:example'
navigator mail headers 'from:example.test'
navigator mail read <outlook-message-id-or-link>
navigator mail draft --thread <outlook-message-id-or-link> --body-file mail/reply.txt
navigator mail draft --to <address> --subject <subject> --body-file mail/draft.txt --attach <file>
navigator mail draft --draft-id <outlook-draft-id> --body-file mail/revised.txt
navigator mail drafts
navigator mail read <outlook-draft-id>
```

Outlook search uses Microsoft Graph mailbox query syntax. `headers` reports exact From, To, and Cc addresses from the
matched messages together with the verified mailbox and source message IDs. An unsent reply uses the selected message's
Reply-To or From header. The draft body uses plain text and the enrolled attorney's signature. Set
`NAVIGATOR_OUTLOOK_SIGNATURE` as the fallback or pass `--no-signature` to omit it explicitly. Each local attachment is
under 3 MB. An explicit attachment list replaces the draft's files, otherwise they stay in place. When editing a reply,
Navigator uses Outlook's identification of the draft's own text to keep the quoted history. It reads the draft back by
ID to verify recipients, text, conversation and draft state. It verifies the bytes of a replacement attachment list. If
verification fails, reopen the reported draft ID before retrying. Review and send the draft in Outlook.

`save` and `attachments` read the original MIME without replacing existing files. `file` checks the entire Outlook
conversation for attachments before writing. Use `parse <message-id-or-link>` to file a message and its attachments on a
Project belonging to the same Firm. `navigator site mail file` files inbound attachments. After recording an attributed
Inbox message and filing its attachments, `navigator inbox process <message> --apply --outlook <message-id>` moves the
Outlook copy to that mailbox's Archive folder. Repeating the command recognizes a copy already there.

## Land a Gmail thread before archiving

From the destination Project checkout, run `navigator mail file <gmail-thread-id> --land` to file all current non-draft
messages. It stages private Pointers for the original messages and attachments, waits for one Project review, and
verifies the exact Pointers on `main`. The command reports merge and check failures as blockers. A retry reuses the
Communications and documents already filed.

After landing, the command reads the thread again. It reports `safe_to_archive_gmail_thread` only when the current
non-draft message IDs match the verified filing. A reply received during the review requires another filing pass. The
command leaves message labels untouched. Agents use the Gmail MCP connector for mailbox operations, including archive
after verification.

## Automatic matter filing

Apply the matter's code as a Gmail label to its conversations, then run:

```bash
navigator mail sync --project <code> --host <host> --kind letter --watch
```

Without `--watch`, one pass files all matching threads. `--label` selects an explicitly chosen Gmail label instead of
the Project code. Watching checks every 30 seconds and ends with Ctrl-C. It reads both received messages and the
lawyer's sent follow-ups in those conversations; drafts stay unfiled until the lawyer sends them. It never changes Gmail
messages or labels. The supplied kind classifies attachments, which remain internal.

Each message keeps its Gmail message ID scoped to the source mailbox for idempotency. Gmail's SENT label marks a message
as outbound, including one sent from another address on that account. Without it, the sender's address decides, as in
[Parse one message into the log](#parse-one-message-into-the-log). The Communication links a content-addressed raw email
Asset preserving From, To, Cc, Date, Subject, MIME and attachments; its normalized body uses the shared quoted-history
and signature stripping. Replays reuse the Communication and attachment documents. Email bytes stay in Navigator
storage.

## Provision Gmail for navigator mail

Standing up a Firm includes one Google OAuth client for `navigator mail`. The deployment operator creates it once; each
lawyer machine then signs in with it. `navigator mail setup`, `navigator mail login`, and a missing refresh token name
this section when the client or the sign-in is missing.

| Piece | Where it lives |
| --- | --- |
| GCP project | The Firm's runtime project, the one `hudson ops gcp setup --project-id` provisions. |
| Gmail API | `gmail.googleapis.com`, enabled in that project by `hudson ops gcp setup`. |
| Consent screen | Google Auth Platform, Audience: **Internal**. |
| OAuth client | Google Auth Platform, Clients: application type **Desktop app**. |
| Scopes | `gmail.readonly` and `gmail.compose`, nothing else. |
| Client id | Not a secret; the operator gives it and the project id to each lawyer. |
| Client secret | Secret Manager secret `navigator-mail-oauth-client-secret` in the same project. |

The project sits in the Firm's Google Workspace organization, which is what lets the consent screen be Internal: only
the Firm's Workspace accounts can authorize, and Google requires no app verification. The full scope URLs are
`https://www.googleapis.com/auth/gmail.readonly` and `https://www.googleapis.com/auth/gmail.compose`. The secret's
payload is the bare client secret string, which `navigator mail login` trims and stores.

### Operator: create the client

1. Check that the project has the Gmail API. `hudson ops gcp setup` enables it with every other required API,
   and `hudson ops gcp services --project-id <project>` reports drift: one `ok` or `MISSING` line per required API and a
   nonzero exit when any is disabled. Re-run `hudson ops gcp setup` to enable a missing one.
2. In the Google Cloud console for that project, open **Google Auth Platform**. Under **Branding**, name the app; under
   **Audience**, choose **Internal**; under **Data Access**, add the two Gmail scopes above.
3. Under **Clients**, create an OAuth client of type **Desktop app**. Google offers no public API that creates a Desktop
   OAuth client, so this step stays in the console and no `ops` verb performs it.
4. Store the client secret in Secret Manager, pasting it on standard input so it never reaches shell history:

   ```bash
   gcloud secrets create navigator-mail-oauth-client-secret --project <project> --replication-policy=automatic
   gcloud secrets versions add navigator-mail-oauth-client-secret --project <project> --data-file=-
   ```

5. Grant the provisioning operator `roles/secretmanager.secretAccessor` on that secret alone.

The operator can choose another secret with `hudson ops gmail-client --secret`; the default is
`navigator-mail-oauth-client-secret`.

### Lawyer machine: sign in

```bash
navigator mail setup --account <lawyer>@<firm-domain> --client-id <oauth-client-id>
navigator mail login
navigator mail setup
```

An operator provisions the shared client secret into the existing local Keychain before sign-in:

```bash
hudson ops gmail-client --project <project> --client-id <oauth-client-id>
```

That operator command uses the current Google Cloud identity and never prints the secret. `navigator mail login` reads
the same Keychain item and opens Google sign-in. A lawyer can instead provide Google's downloaded client JSON with
`--client-secret-file`; neither route requires Navigator to run `gcloud`.

## Draft-only setup

Save the Gmail address and OAuth client id once:

```bash
navigator mail setup --account lawyer@example.test --client-id <oauth-client-id>
```

The account and client-id flags are required together. The command saves these settings, then checks the draft-only
path. Settings are written atomically with owner-only permissions to `~/.navigator.mail.json`. The file contains no
refresh token. The location follows the credential-path overrides: `NAVIGATOR_CREDENTIALS_FILE` first, then
`NAVIGATOR_CONFIG_DIR`, with the credential file's extension replaced by `.mail.json`. Nonblank
`NAVIGATOR_GMAIL_ACCOUNT` and `NAVIGATOR_GMAIL_CLIENT_ID` override the saved values independently.

`navigator mail setup` checks the saved settings and environment overrides and prints the fix for each gap. It reports
`ok` or `MISSING` for the account, client id, and Keychain refresh token, and fails until all three are present. It
reports the client secret as `ok` or `optional`; the secret never blocks readiness. Saved settings remain available even
when the token check fails. Output contains fixed text only, never the account, client id, secret, or token. When the
token is missing, it points to `navigator mail login`.

Shared Secret Manager provisioning belongs to `hudson ops gmail-client`. Account settings preserve existing cloud
identifiers for compatibility, but `navigator mail login` never uses them to access Google Cloud. The operator command
reports permission and missing-secret failures separately and prints neither provider output nor secret bytes.

## Authorize Gmail

`navigator mail login` runs Google's installed-app OAuth flow and stores the refresh token:

```bash
navigator mail login
navigator mail login --client-secret-file ~/Downloads/client_secret_<id>.json
```

- **Settings.** It uses the account and client id saved by `navigator mail setup`, or their environment
  overrides.
- **Client secret.** Google's Desktop-app clients require a client secret at the token endpoint. The CLI reads it from
  the Keychain item whose service is `com.neonlaw.navigator.gmail.client-secret` and whose account is the client id.
  `--client-secret-file` reads `installed.client_secret` from Google's downloaded client JSON, refuses a file for a
  different client id, and stores the secret. Without a file, the CLI reads Keychain and then prompts with echo off when
  no secret is stored. Cloud-provisioning flags direct the caller to Hudson ops rather than running `gcloud`. The secret
  is never printed or logged.
- **Browser.** A one-shot listener binds `127.0.0.1` on a random port as the redirect. The CLI opens the Google
  consent page with `open` and prints the URL too. The request uses PKCE (S256), a random `state` the redirect must
  echo, `access_type=offline`, `prompt=consent`, and `login_hint` set to the configured account. A `state` mismatch
  refuses the code. The listener waits five minutes.
- **Scopes.** The request names exactly `gmail.readonly` and `gmail.compose`. After the exchange the CLI checks the
  granted scopes. A token missing either scope, or carrying any other, is revoked at Google and not stored. A token for
  a different Gmail account than the configured one is also revoked.
- **Storage.** The refresh token goes into the existing Keychain item, replacing any earlier token.

Every later refresh checks the granted scopes again. A stored token carrying any other scope is deleted from the
Keychain, and the command fails until `navigator mail login` runs again.

Gmail offers no narrower scope that creates drafts, and `gmail.compose` can send at Google's level; the guard is that
this CLI has no send verb and calls no send endpoint (a test pins the endpoint list). Removing the Gmail INBOX label
needs `gmail.modify`. After recording the message, remove INBOX with the Gmail connector or archive it in Gmail. The CLI
reports that action when an existing command passes `inbox process --apply --gmail`.

Use `--all` to follow Gmail pagination. By default, search returns the first page.

`navigator mail inbox-preview [--limit <threads>]` lists all pending threads in the configured Gmail account's Inbox,
oldest first. Each JSON record includes the IDs and Gmail timestamps of the messages still in that thread's Inbox. The
limit applies after ordering. Preview reads IDs, timestamps and labels. The mailbox and Project records stay unchanged.

Search adds the current Project client's email to the Gmail query when `navigator.yaml` provides `client_dri`. This is a
search convenience, not an authorization boundary. Filing compares the message participants with that contact and warns
when they do not match. The authenticated Navigator API still enforces Project participation. The message idempotency
key combines the normalized Gmail profile address and Gmail message id; reusing it in a different Project is rejected.

For drafting, provide the substantive message body. The command uses the stored signature for the sending account's
Person and reports `signature: source=runtime person=<person id> revision=<row updated_at>`. The attorney edits that row
on their account page. With multiple Navigator sessions, pass `--host <site>` to select the deployment. If the selected
site cannot supply a signature, the command reports the cause and uses `NAVIGATOR_GMAIL_SIGNATURE` when set. Pass
`--gmail-signature` to explicitly use the sending account's [Gmail signature
setting](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.settings.sendAs), or `--no-signature`
to leave the draft unsigned. Draft output ends with the signature source. The CLI appends one copy, replacing repeated
matching trailing copies without changing other prose or quoted context. Signature insertion preserves the draft's
recipients, reply headers and attachment bytes. With `--gmail-signature`, the HTML part preserves the account
signature's original formatting and links. The plain-text part carries its text.

A matching signature on its own lines before quoted history or other text requires review. The CLI refuses before
contacting Gmail, leaving any existing draft untouched. Clearly quoted lines prefixed with `>` and inline prose stay
intact. An attorney decides which unquoted block is current or historical.

The signature is the close, so the body ends without a sign-off: the CLI warns on stderr when the last line above the
signature is one ("Thanks!", "Best,"). `--html-body-file` takes an HTML body in place of `--body-file`, for bold topic
headings; the draft carries it with a plain-text part derived from it, and the signature is appended to both. With
`--thread`, the replied-to message follows the signature as `>`-quoted history, as the Gmail client quotes it. The
attorney reviews the complete unsent draft and confirms one signature before personally sending. Do not insert another
signature during that review.

### Find a Gmail link's API id

`navigator mail id '<gmail web URL or id>'` prints the Gmail API ID offline. It reads a conversation link, the
conversation viewUrl `#all/thread-f:<n>|msg-f:<n>`, or the message-specific URL from Gmail's **Show original** menu.
Pass that ID to a Gmail client that takes API IDs, such as the Gmail connector.

A link to mail the mailbox started decodes to a `thread-a` or `msg-a` browser reference, whose number is not an API ID,
and Gmail's API offers no lookup by it. `mail id`, `mail save`, `mail parse`, and `mail attachments` report the decoded
reference and the next step: open **Show original**, copy the Message ID that page shows, and search for it. The search
prints the API thread ID, which every one of those verbs accepts.

```bash
navigator mail search --unscoped 'rfc822msgid:<Message ID>'
```

### Read a Gmail conversation

`navigator mail read <thread>` accepts a Gmail API thread ID or a conversation URL copied from Gmail, including
`https://mail.google.com/mail/u/0/#inbox/<thread>` and the conversation viewUrl
`https://mail.google.com/mail/?authuser=<mailbox>#all/thread-f:<n>|msg-f:<n>`. For a message-specific Gmail URL, the CLI
looks up the message's thread before displaying it. If Gmail's browser token cannot be resolved, find the API thread ID
with the `rfc822msgid:` search above.

## Recipients

`--to`, `--cc`, and `--bcc` each repeat or take a comma-separated list. For two parties, pass `--to a@example.test --to
b@example.test --cc c@example.test`. Omit recipient flags to compose before you know the destination. With `--draft-id
<id> --to <address>`, add a recipient to that draft. Other recipient headers are retained.

## Client callback number

In a body file for `navigator mail draft`, use `{{lawyer_mobile}}` to insert the signed-in lawyer's mobile Person Phone.
The command names a missing mobile number before saving the draft. The counsel block uses the Firm's office number.

## Attachments

`navigator mail draft --attach <path>` adds a file to the draft; repeat the flag for more files. It works with `--to`,
`--subject`, `--body-file`, `--thread`, and `--draft-id`. The CLI reads each file's bytes from disk, so they never pass
through an agent's context.

```bash
navigator mail draft --to client@example.test --subject "Engagement letter" --body-file body.txt \
  --attach letter.pdf --attach exhibit-a.png
```

- **File name.** Each attachment keeps its file name. A name with a line break or other control character is refused.
- **MIME type.** The extension sets the type, so `.pdf` is `application/pdf`. An unknown extension is sent as
  `application/octet-stream`.
- **Size.** Gmail's limit is 25 MB (25,000,000 bytes) for the encoded message. The CLI checks each file and the whole
  draft against it from file sizes, before any network call, and names the oversized file when one alone is too large.
- **Replies.** With `--thread`, the draft keeps the thread ID and the `In-Reply-To` and `References` headers.
- **Updates.** An explicit attachment list replaces existing attachments. An update without an attachment flag
  keeps the existing attachment bytes. A recipient-only update retains the existing body.

Attach files from the checkout or session temporary directory. `--attach-notation <path>` renders a PDF and prints the
source path, checkout commit, and attachment SHA-256. `--project <code>` stores the association with the Gmail draft ID
in the local CLI state. After the lawyer sends the message, apply the Project's Gmail label and use `navigator mail
sync` to file the sent Communication.

From the Project checkout, a Gmail draft also writes an unsent copy to the git-ignored `mail/` folder. The local copy
carries an `X-Unsent` header and cannot be filed as a Communication.

### Review and remove unsent Gmail drafts

`navigator mail drafts` lists unsent drafts with their draft and thread IDs, To and Cc addresses, subject, timestamp,
attachment names and sizes, and known Project. Pass `--project <code>` to see drafts associated with that Project. The
CLI can also match recipients to the client contact in the current Project checkout.

`navigator mail draft --delete <draft-id> --dry-run` verifies the draft ID and previews the removal. Omit `--dry-run` to
permanently delete that unsent draft. The command verifies Gmail's draft label and uses the [dedicated draft
endpoint](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.drafts/delete).

### A local `.eml` draft

For a Firm without Gmail, `navigator mail draft --eml <path>` writes the draft to a new RFC 5322 file and never contacts
Gmail. The file is UTF-8 with CRLF line ends and `X-Unsent: 1`, so mail clients open it as an unsent draft. It has no
`From:` and no signature; the lawyer's own client fills both. `--attach` files become MIME parts, and `--in-reply-to
<message-id>` sets `In-Reply-To` and `References` for a reply. `--thread` and `--draft-id` name Gmail objects and are
refused with `--eml`, and an existing file is never replaced.

```bash
navigator mail draft --eml ~/Downloads/acme-auto-ny-2026-12-02-draft-agreement.eml --to client@example.test \
  --subject "Draft agreement" --body-file body.txt --attach agreement.pdf
```

## Mail a packet through the mail-center vendor

`navigator mail packet` hands a signed packet to the Firm's mail-center vendor for printing and physical mail. It saves
an unsent Gmail draft to the vendor with the PDFs attached, and puts a job sheet in the body: the documents in order,
the recipient's address block, the service, the return receipt, the printing instructions (single-sided, no staples),
and the mail-by date. The draft stays unfiled until the lawyer sends it. A labeled conversation is then filed by `mail
sync`. Nothing is sent: the lawyer reviews and sends the draft, and the vendor replies with the receipts.

```bash
navigator mail packet "documents/correspondence/2026.11.12_reply_signed.pdf" \
  --vendor jobs@mail-center.example --recipient "Internal Revenue Service" --recipient "Sampleton, UT 84000" \
  --service certified --return-receipt --mail-by 2026-11-13 --dry-run
```

- **Signed revision only.** A PDF stamped "PREVIEW, NOT FOR FILING", one whose counsel signature still reads `/s/
  DRAFT`, or one carrying signing lines (`nlsig-…` anchors) whose pointer under `blobs/` records no `signing:` is
  refused before anything is drafted.
- **The vendor is data.** `--vendor` is the vendor's email from its Person or Entity row; no vendor address is compiled
  in.
- **`--dry-run`** prints the draft's recipient, subject, and job sheet, and contacts neither Gmail nor Navigator.

### File the vendor's mailing receipt

Save the vendor's original `.eml` through the approved mailbox interface, then run
`navigator mail parse <saved-reply.eml> --kind receipt`. The `filing_receipt` JSON includes the stored direction, the
reply's `communication_id`, and the `attachment_document_ids` linked to the message. Verify that the reply is inbound
and identify the internal PDF receipt among those documents.

After the sent packet is filed, run `navigator project communication mailing-proof <packet-id>` with `--receipt-message
<communication-id>` and `--document <attachment-document-id>`. Pass the article number, mailing date, and proof kind
from the reviewed receipt. For a mailing receipt, supply `--check-on` to create the check-delivery Task. Link return
receipts and unclaimed returns to the same sent packet. The proof command verifies that the document belongs to the
filed reply.

## Parse one message into the log

`navigator mail parse <reference>` files one message as a Project-scoped Communication — the same record write `file`
makes for a whole thread, but for a single message the lawyer points at:

- **Gmail reference.** Use a message ID, a one-message thread ID, or its Gmail web URL, including the conversation
  viewUrl `#all/thread-f:<n>|msg-f:<n>`. For a thread with several messages, select one message ID. The CLI fetches its
  RFC 822 bytes and warns if participants differ from the Project contact.
- **Local .eml.** A saved message files from its own MIME bytes. A Gmail save receipt supplies the source mailbox,
  message ID, and SENT label. For other exports, pass `--mailbox` to identify the Firm mailbox. On a refile, verified
  sender information can correct the direction of the existing Communication. Use `--visibility client` to share the
  full original, including its embedded parts. The evidence source uses the saved Gmail thread ID, the `X-GM-THRID`
  header, or the message reference. For an older saved copy, pass a verified `--gmail-thread-id`.
- **Direction.** A message files as outbound when Gmail labels it SENT, or when its From is the filing mailbox, an
  address or alias of the filing lawyer or of a member of the Project's Firm, or an address on a domain of that Firm's
  Brands. A copy without the SENT label still files as outbound when a colleague sent it. The counterparty is the
  recipient outside the Firm, from To and then Cc. A message whose every recipient is also the Firm's files as
  `internal`, which no client view shows. Each Firm mailbox's copy of one message reports `deduped`.
- **Other local files.** The path uploads as an internal document of kind `letter`. Use `--kind` to classify it.

Both mail inputs file an internal original, a Communication, and one document per non-inline attachment. The Message-ID
(or content digest when absent) and dated attachment names identify each filing. In the Project checkout, `parse` writes
the dated YAML pointers under `blobs/Emails/<segment>/`. The segment is the provenance id. When that name matches a
scaffold gitignore suffix (`*.local`, `*.pdf`, or `*.docx`), the segment replaces `.` with `-` and appends a short
digest, so Git can track the Pointer. A message already filed under the provenance-id folder keeps that folder.
Repeating the filing with a Gmail URL or its saved copy reuses the same documents and pointers. `--kind` classifies the
attachments. `--project` and `--host` default to `navigator.yaml`.

Use `--body-as receipt` to render the body as a dated Receipt Document. Chrome or Chromium prints the body with embedded
MIME images in a private profile. Set `CHROME_BINARY` to the executable when Chrome or Chromium is installed elsewhere.
Inline logos used by the body stay in the original and the PDF. Pass `--receipt <yaml>` to set the expense details.

With a Gmail message, `mail parse --land` reports a thread ready to archive only after verifying delivery of the filed
pointers and reading back that there are no other non-draft messages in the thread. If the pointers are already on
`main`, check the deployment separately before archiving.

The Project's pinned release must recognize the `Emails` document folder. The command names an incompatible pin before
uploading bytes or writing pointers.

## Save a message's .eml copy

`navigator mail save <gmail-web-url-or-id>` fetches the message with `format=raw` — the complete RFC 822 copy — and
writes it into `mail/`. From a Project checkout, it also files the message using the same Communication and document
path as `mail parse`. Use `--dir <path>` to save only.

```bash
navigator mail save "https://mail.google.com/mail/u/0/#inbox/18fa3bc2d4e5f6a7"
# Saved mail/2026.10.30_Retainer_questions.eml (message 18fa3bc2d4e5f6a7)
```

Both `mail save` and `mail parse` accept a Gmail message ID or a one-message Gmail thread ID, as a bare ID or a web URL.
Use Gmail's **Show original** URL to select a single message in a longer conversation. For a thread with several
messages, choose a message ID before saving or filing. The save receipt beside the original bytes records the source
mailbox, Gmail message ID, and SENT and DRAFT labels. URL filing and saved-copy filing record the same Gmail identity.
They use the RFC 822 identifier, or the message digest when there is no Message-ID, to file the Communication once.

- **Default path.** `mail/` in the current directory. An explicit `--dir` saves locally without filing.
- **Filename convention.** The default name is `YYYY.MM.DD_<subject>.eml`, the send date first, the subject as a
  path-safe slug. When that name holds another message, the CLI appends the Gmail message ID before `.eml`.
- **Never clobbers.** Saving the same message again reuses its existing copy. An explicit `--name` must carry the
  send-date prefix and `.eml` extension, and a collision with different contents is refused.
- **Authorization.** With piped or closed input, the CLI returns an error when the Keychain needs interaction.
  Run `navigator mail login` interactively when the stored grant is missing or revoked.

`mail/` is git-ignored — saved mail is a matter fact, never Git — and the Project gate refuses it. It is also where
`navigator project sync` keeps the bytes of every document whose slug begins `mail/` (pointer under `blobs/mail/`), such
as the attachments `navigator site mail file` stages. Saving reads Gmail without modifying the message or its labels.

## Save a message's attachments

`navigator mail attachments <gmail-web-url-or-id> --dir <dir>` fetches the message with `format=raw` and writes each
attachment's decoded bytes into `<dir>`, one file per attachment:

```bash
navigator mail attachments "https://mail.google.com/mail/u/0/#inbox/18fa3bc2d4e5f6a7" --dir mail/18fa3bc2d4e5f6a7
# Engagement Letter.pdf  48213 bytes  sha256:<64 hex>  written
```

- **Output.** One line per file: the name, the byte count, the sha256, and `written` or `already present`. The bytes go
  only to disk, never to stdout.
- **Filenames.** Each file keeps its attachment's filename, with surrounding whitespace trimmed. A name with a path
  separator or a control character, or one that is empty or only dots, refuses the run before anything is written. Pass
  `--only` to pick the other attachments. An unnamed part takes its name from its media type: `invite.ics` for a
  calendar part, and otherwise `attachment` with that type's extension, or `.bin` when the type is unknown. `mail parse`
  files the same name after the message date, as `<date>_invite.ics`. Two attachments with the same name and identical
  bytes produce one file. With different bytes, the later one gets `-2`, `-3`, and so on before the extension.
- **Never clobbers.** An existing file with identical bytes is left alone, so a re-run is idempotent. An existing file
  with different bytes refuses the whole run before anything is written.
- **`--only <glob>`.** Writes only filenames matching the glob. `*` matches any run of characters and `?` matches one.
  Matching ignores ASCII case, so `--only '*.pdf'` matches `Letter.PDF`.
- **Inline images.** Images marked inline, such as a signature logo or a pasted screenshot, are skipped unless you pass
  `--include-inline`. Other inline parts, such as a PDF that Apple Mail marks inline, are written. A forwarded message
  is written as one `.eml` file.

Point `--dir` at a git-ignored folder such as `mail/`. Legal files never belong in Git. This verb uploads nothing. To
file an attachment, use `navigator site document upload`.

## Save a Navigator inbox message's attachments

A message Navigator already received has no Gmail read to make. `navigator inbox attachments` takes the message id from
`navigator inbox list` and a `--dir`, and writes the attachments the message's plan lists:

```bash
navigator inbox attachments 0198f3a2-6c1e-7b3a-9d2f-4e5a6b7c8d9e --dir mail/0198f3a2
navigator inbox process 0198f3a2-6c1e-7b3a-9d2f-4e5a6b7c8d9e --dir mail/0198f3a2
```

The second form prints the plan, writes the same files, and ends with the commands a lawyer chooses from next. Both
record nothing without `--apply`. The output lines, the filename refusals, `--only`, and the never-clobber rule are the
ones above. Each file must hash to the sha256 the plan lists, or the run writes nothing. It works for a message still in
triage; once the conversation has a matter, the caller must see that matter firm-side. Quarantined attachments are never
linked to a message, so they are never listed or served.
