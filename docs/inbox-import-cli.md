# `navigator inbox import`

Import exported email and LinkedIn messages into a Firm's Inbox. The server retains the original payload, parses
Messages, threads and deduplicates them, and files attachments when a Project is supplied.

The command is ingest-only: there is no `navigator inbox send` command. `--dry-run` needs no login.

Log in with `navigator site login --host https://your-deployment.example` before transferring imports.

A successful import exits 0, including a fully deduplicated replay. Retrying is a reconcile step: existing ids are
reused and any missing attachment filing or attribution is completed.

Supported sources:

- `--source=email`: one RFC 5322 message per `.eml` file, or a directory of files with `--dir`.
- `--source=linkedin`: `messages.csv` from a LinkedIn data export.

```bash
# Import one message and attribute its Conversation to a Project.
navigator inbox import --source=email --mailbox=lawyer@neonlaw.com \
  --file=notice.eml --project=sample-litigation

# Import a directory of messages.
navigator inbox import --source=email --mailbox=lawyer@neonlaw.com --dir=./thread

# Import a LinkedIn export using the exporting account's profile URL.
navigator inbox import --source=linkedin --mailbox='https://www.linkedin.com/in/your-profile' \
  --file=messages.csv
```

Re-run the same command after an interrupted request. Existing Message and Conversation ids are reused; retries finish
missing attachment filings and attribution. The archive key stays the same for identical bytes in the same Firm and
mailbox. Original attachment names remain on the Message; filed document identities preserve extensions or use `.bin`
when the provider supplied none.

For the email and LinkedIn sources, `--dry-run` prints the request JSON with its base64 payload and skips login and
network access. `--host` selects the deployment's stored session. `--project` supplies a visible Project code.

Remote deployments require HTTPS. The command refuses redirects to keep credentials and payloads on the selected
deployment; HTTP is allowed for a local loopback fixture.

## Import Gmail messages for review

Preview the direct import using a Message ID from `navigator mail inbox-preview`. The preview checks the configured
Google account and prints the proposed operation. Pass `--apply` to copy that Message into the Navigator Inbox.

```sh
navigator mail import-inbox 18fa3bc2d4e5f6a7 --mailbox lawyer@example.test --apply
```

Use `--thread` to copy all non-draft Messages from one thread in Gmail timestamp order.

```sh
navigator mail import-inbox 112210f47de98115 --thread --mailbox lawyer@example.test --apply
```

The command verifies the Gmail mailbox before reading the selected thread and keeps the Gmail thread ID on the Inbox
import. Omit `--apply` to check the mailbox without reading the thread or writing records. If a Message fails to import,
retry the same thread to finish it. Earlier Messages retain their Inbox IDs.

Save each Gmail Message with `navigator mail save`. Import its RFC 5322 file through the authenticated Inbox route.

```sh
navigator inbox import --source gmail --mailbox lawyer@example.test --file mail/example.eml
```

Sign in as the lawyer with the verified mailbox. The server checks mailbox ownership and current Firm membership. Replay
reuses the provider Message-ID. The server scans Gmail attachments and stages clean files in the verified owner's My
Inbox. Both received and historically sent Gmail Messages enter the review queue. Open Navigator's Inbox triage queue to
select a Project and confirm each filing. The Gmail adapter rejects `--project`. Its dry run reports the operation and
skips payload output and network access.

## Shared Inbox and Gmail archive

A Firm Admin DRI sets up a Shared Inbox with the Group address and dedicated SMTP receiving address. Navigator routes
only the authenticated provider envelope to that Shared Inbox. The roster controls access to its Conversations.

The web archive action uses a separate Google OAuth client configured with `NAVIGATOR_GMAIL_ARCHIVE_CLIENT_ID`,
`NAVIGATOR_GMAIL_ARCHIVE_CLIENT_SECRET`, and `NAVIGATOR_GMAIL_ARCHIVE_REDIRECT_URI`. Register an HTTPS redirect URI
under the serving origin ending in `/app/inbox/gmail/archive/callback`. The action uses one online consent, verifies the
mailbox and current filing, and records success after Gmail confirms the labels. It can be retried after a missing
filing or failed readback.

## Draft a reply in Gmail

The owner of a verified personal Gmail Inbox Mailbox can draft a reply from an inbound Conversation. Navigator opens
Google consent for that submission, checks the Gmail account and the original message, then opens a link to the unsent
draft. The lawyer reviews and sends it from Gmail. A repeated submission reuses the saved result. When Gmail could not
confirm the result, check that account's Drafts before starting a new submission.

Configure a separate OAuth client with `NAVIGATOR_GMAIL_DRAFT_CLIENT_ID`, `NAVIGATOR_GMAIL_DRAFT_CLIENT_SECRET`, and
`NAVIGATOR_GMAIL_DRAFT_REDIRECT_URI`. Register an HTTPS redirect URI on the serving origin ending in
`/app/inbox/gmail/drafts/callback`. Enable the Gmail API for that client. The action requests `gmail.compose` to create
the draft and `gmail.metadata` to verify the account, source message and thread.

## Server requirements

The command calls `POST /app/api/inbox/import` with a lawyer-tier session. Writing imports requires the PostgreSQL Inbox
authority; see [PostgreSQL tooling](postgres-tooling.md). A server dry run can parse and preview without that authority.

The deduplication key is `(firm, channel, provider_account, provider_message_id)`.

Mail whose sender matches the importing mailbox becomes an outbound Message authored by the importing lawyer. Historical
delivery is recorded as `received`, so imports do not queue a provider send.

For a generic email import without a Project, attachments remain in the archived payload. A later generic email import
with `--project` files them through the shared document pipeline.

## Errors

- Unsupported sources, unreadable or empty files, invalid payloads, and missing dates fail clearly.
- Gmail import rejects malware before writing records. If the scanner is temporarily unavailable, retry the import.
- A dropped connection can leave a partially completed import. Re-run the same command to reconcile it; Message ids and
  attachment filings remain stable.
