---
name: triage-email
description: >-
  Empty the Gmail inbox. Match each message to a Navigator Project with Jev, file it and land its pointers, record the
  Tasks, Deadlines, and single-purpose drafts it calls for, then archive it.
---

# Triage email

The goal of a run is an empty inbox. Every message is assigned to a Project, filed with its pointers landed in that
Project's repository, given the Tasks, Deadlines, and unsent drafts it calls for, and then archived. When the Project, a
date, the follow-up a message needs, or a draft's recipient or purpose is uncertain, ask the lawyer. A message leaves
the inbox only after its filing reads back.

Run `/triage-email` from the configured Navigator workspace root. Discover eligible Projects from immediate child
checkouts with a `navigator.yaml`. Verify each candidate's code, host, and the lawyer's access against Navigator. Use
only Projects with a verified checkout in this workspace. File general Firm mail, including notices, receipts,
newsletters, and vendor mail, in the Firm's private administrative Project once the lawyer confirms that fit for the
message or its category. Keep messages without a confirmed destination in Gmail and bring them to the lawyer.

Use the Gmail MCP connector for all mailbox operations and verify the connected account before reading. If it needs
sign-in, stop and report it. Compare the connected account's address with the mailbox that `navigator mail route
--project <code> --host <host>` reports. When they differ, for example after the mailbox's primary address is renamed,
stop before staging any message and report both addresses. The lawyer corrects the mailbox Navigator records; keep the
CLI's mailbox check in place. Enumerate every page of the `INBOX` label, including read mail, before archiving any
messages. A thread search returns only some of a long thread's messages, so read the full message list of each thread
with more messages than the search returned. Queue individual messages oldest first by provider timestamp and track them
by mailbox and provider message ID. Keep at most three original reads in flight and serialize writes to each Project
checkout.

## Match and file

1. **Stage the original for matching.** Save the exact Gmail message with `navigator mail save <message-id> --dir
   <checkout>/mail/<run>` into the Firm's administrative Project checkout, and confirm with `git check-ignore` that the
   directory is ignored. Verify the headers and Internet Message-ID. Keep raw bytes and tool output containing them out
   of the transcript. If the original cannot be saved directly to a private file, leave the message in Gmail and record
   the blocker.
2. **Get a proposal.** Import the verified file with `navigator inbox import --source gmail --mailbox <mailbox> --file
   <file> --host <host>`. Record the returned Navigator Message ID. Run `navigator inbox assign-matches --host <host>`
   after importing the queued messages. Navigator first looks up the RFC 5322 Message-ID, then the original SHA-256,
   against filed Communications and the Inbox. An `already_filed` decision archives with no new filing. A later copy of
   a message in this run attaches to the first copy's decision. Otherwise Navigator checks participant addresses, then
   uses its gated Jev matcher with the live Project names and descriptions. Join proposals to imports by Navigator
   Message ID. Resolve a proposed Project ID to a verified workspace checkout through `navigator project list --json
   --host <host>`.
3. **Escalate unresolved matches.** Hand weak, missing, refused, or out-of-workspace proposals to the supervising agent
   running the frontier model in the main session. Give it the message metadata, matching reason, and eligible Project
   descriptions. Read only the message detail needed to resolve it. The supervisor can propose a Project or mark the
   message unresolved. Use the same path when Navigator's Jev gate is closed or Jev is unavailable.
4. **Confirm and file.** Present the account, sender, date, subject, proposed Project, and matching evidence, grouped by
   proposed Project in one table. Get and record the lawyer's explicit destination approval for each message; the lawyer
   can approve a group at once. The lawyer can correct the Project, skip, or stop. Verify the Project's code and host in
   `navigator.yaml` and its enrolled account and provider through `navigator mail route --project <code> --host <host>`.
   Leave mismatches and Microsoft 365 routes in Gmail. Place the original under the selected checkout's ignored `mail/`
   directory. Run `navigator mail parse mail/<file>.eml --project <code> --host <host> --land`. Read back the
   Communication and exact internal pointers under `blobs/mail/`, including filed attachment results. Verify the
   pointers are on the Project repository's main branch and its `cd` run concluded. Keep raw mail and attachments out of
   Git.
5. **Record the follow-up.** Read the filed message and decide what it calls for. Record each docket date as a Deadline
   through the Project's court date review (`navigator project deadline review`), with its authority and source. Record
   work to do, including verifying an unconfirmed date, as a Task with `navigator project task create --project <code>
   --title <title> --due-on <date> --host <host>` and an assignee when known. Check the Project's existing Deadlines and
   Tasks first and update a matching row instead of adding another. Read `navigator mail route --project <code> --host
   <host>` and prepare each needed reply or outreach as an unsent draft on that route's `draft_surface`, threaded to the
   message it answers. Each draft does one thing: one request, answer, or notice for one purpose. Split a reply that
   would carry several purposes into separate drafts. Never send. When a message needs nothing more, record that in its
   note. Read back each Task, Deadline, and draft, and record their IDs in the ledger.
6. **Archive the filed message.** Once filing is verified, including a message found already on file, use the Gmail
   connector's `unlabel_message` to remove only `INBOX` from each verified message ID. Archiving needs no separate
   request. Recheck the enrolled account and route before the archive. Read back each message's labels before recording
   it as archived. Never use thread archive for this sweep. A failed or deferred filing remains in Gmail, including when
   another message in its conversation is filed.

Search Gmail again after the sweep. Process newly arrived message IDs while the run continues and report any previously
encountered messages still in the inbox with the reason and next action. Say the inbox is clear only after Gmail
confirms it is empty.

## Check the Projects' release pins

After message routing and filing, resolve the published stable Navigator release once with `gh release view --repo
neon-law/navigator --json tagName,url` and read its notes. Check each touched Project's pin once. Apply the
`navigator-version-bump` procedure at most once per Project, honoring the configured source and mirrors, or hand it off
to the fleet bump. Reuse any open release review and record its result, including failed checks and pending deployment.
Share that result across the Project's message records. Filing can proceed while the release review is pending.

Keep the private session ledger keyed by provider, mailbox, and message ID. Record the Navigator Message ID, matching
evidence, Project approval, original SHA-256, filing receipt, Task, Deadline, and draft IDs, and Gmail label readback.
On retry, match the original bytes and read back the existing Communication, pointers, Tasks, Deadlines, and drafts
before repeating a write. Verify the current Gmail label before retrying an archive. Reuse the recorded Project release
review.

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
- Use `filed`, `already on file`, `refused`, or `not filed` for filing status. Set `filed` or `already on file` after
  checking the Communication and dated pointer. Put their references in filing proof. Record the refusal or decision in
  the note. List the message's Task, Deadline, and draft IDs in the note, or say it needed no follow-up.
- Use `yes` for archived only after the mailbox confirms the archive. Use `no` when the message is left in the inbox or
  the archive is unconfirmed. Record the lawyer's destination approval and the next action for unfinished rows.
- Populate the Gmail columns for Gmail messages. Fill the provider columns with `gmail`, the mailbox, and the same IDs.

Reread the CSV and reconcile its rows with the messages encountered. Report its private path and the disposition counts
in the session, including an unreachable Gmail connector.
