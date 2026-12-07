---
name: triage-email
description: Triage Gmail and Microsoft 365 inboxes one email at a time from the Navigator workspace.
---

# Triage email

Run `/triage-email` from the top-level workspace that holds the Project checkouts. Use the configured root throughout.
Discover Projects from immediate child checkouts with a `navigator.yaml`.

Connect to the user's Gmail and Microsoft 365 mailboxes. Use the Gmail MCP connector for all Gmail mailbox operations.
Use the Outlook Email connector for Microsoft 365, or the user's signed-in Outlook on the web when needed. Identify
which accounts are accessible. If one needs sign-in, name it and offer to continue with the available inbox. Page
through the inboxes, including read mail. Expand conversations into individual messages and track each by account and
provider message ID so pagination and retries keep the place.

Keep at most three independent message reads or original downloads in flight. Use one subagent per message when the
runtime supports delegation and the lawyer approved the route. Run fewer when configured. The main session makes both
lawyer choices serially and queues writes to the same Project checkout in order.

1. **Ask for the Project.** Show the account, sender, date and subject of one message and ask which Project should
   receive it. Wait for the lawyer's choice, even when the thread already has filed messages. Offer to skip or stop. A
   skip leaves the message in its inbox and moves to the next one.
2. **Save the original.** In the selected Project's private checkout, confirm the code and host in `navigator.yaml`. For
   every mailbox action, read `navigator mail route --project <code> --host <host>` and confirm the provider and
   enrolled mailbox. Pause a mismatch for review, keeping the provider and account of the original in the ledger. For
   Gmail, read the selected message in the connector's raw format and decode the base64url bytes directly to an original
   `.eml` under the checkout's ignored `mail/` directory. Keep the raw response out of the session transcript. If direct
   transfer to a private file is unavailable, record the obstacle and leave the message in the inbox. For Microsoft 365,
   use the designated Outlook mailbox. Export the individual message as an original `.eml` with attachments. Outlook on
   the web offers **Download as EML** on the expanded message's menu. Verify the saved headers against the selected
   message, including its Internet Message-ID when available.
3. **Verify the filing.** Run `navigator mail parse mail/<file>.eml --project <code> --host <host>`. Check the
   Communication result and the internal document pointer under `blobs/mail/`. Follow the Project's review procedure to
   land the pointer. Keep the raw mail and attachments out of Git. Reuse a verified filing for the same message and
   Project. If filing is refused or incomplete, report where it stopped and resume there.
4. **Ask what to do next.** Once filing is verified, ask which action the lawyer wants for this
   message. Offer choices that fit, such as an unsent reply draft, recording a deadline, archiving, or simply leaving
   the saved message in the inbox. Carry out only the chosen action. Every composed email stays an unsent draft for the
   lawyer to send personally. Archive only on the lawyer's request after filing reads back and the precise pointers are
   on the Project's main branch. If an action affects a whole conversation, confirm that scope and verify filing for
   every affected message first.

## Check the Projects' release pins

After message routing and filing, resolve the published stable Navigator release once with `gh release view --repo
neon-law/navigator --json tagName,url` and read its notes. Check each touched Project's pin once. Apply the
`navigator-version-bump` procedure at most once per Project, honoring the configured source and mirrors, or hand it off
to the fleet bump. Reuse any open release review and record its result, including failed checks and pending deployment.
Share that result across the Project's message records. Filing can proceed while the release review is pending.

Keep the private session ledger keyed by provider, mailbox, and message ID. Record the Project choice, original SHA-256,
filing receipt, and chosen action. On a retry, match the original bytes and read back the existing Communication and
pointer before repeating a write. Reopen the recorded draft ID to verify or resume an unsent draft. Reuse the recorded
Project release review.

## Save the disposition report

Before ending or pausing a run, write one CSV in the Firm's private administrative Project checkout at
`notes/inbox-triage-YYYY-MM-DD.csv` with `navigator mail disposition-report --dir <checkout>/notes`, passing the rows as
a JSON array on stdin in the column order below. The command chooses the run's local date and the next numeric suffix
when a separate report already exists for that date, and it refuses any directory outside a Project checkout, because
the report holds client names and addresses. Confirm the checkout is the Firm's administrative Project and use `git
check-ignore` to verify the path is ignored before writing. Keep the report in that checkout. If the private destination
is unavailable, record that limitation in the private session and preserve the run's disposition there.

Use the same per-message records for both the report and the private summary. Key rows by provider, mailbox and message
ID so a retry replaces its unfinished outcome. Include every message encountered, including refusals, deliberate skips,
and messages awaiting routing. Write UTF-8 with CSV quoting for commas, quotes, and line breaks.

Keep the columns in this order.

1. `date`, `from`, `subject`, `project`, `filing`, `note`, `archived`.
2. `gmail_thread_id`, `gmail_message_id`, `provider`, `mailbox`, `provider_thread_id`, `provider_message_id`.
3. `destination_approval`, `filing_proof`, `next_action`.

- Take the date, sender, and subject from the saved original or the mailbox connector. Preserve the date's zone.
- Use `filed`, `already on file`, `refused`, or `not filed` for filing status. Set `filed` or `already on file`
  after checking the Communication and dated pointer. Put their references in filing proof. Record the refusal or
  decision in the note.
- Use `yes` for archived only after the mailbox confirms the archive. Use `no` when the message is left in the inbox
  or the archive is unconfirmed. Record the lawyer's destination approval and the next action for unfinished rows.
- Populate the Gmail columns for Gmail messages. Use the provider columns for both Gmail and Microsoft 365.

Reread the CSV and reconcile its rows with the messages encountered. Report its private path and the disposition counts
in the session, including any inaccessible mailbox.
