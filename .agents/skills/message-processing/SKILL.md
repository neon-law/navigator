---
name: message-processing
description: File an original email, verify its Project document pointer, and archive it from the inbox.
---

# File a message

1. Confirm the Project and message. Use `navigator mail route` from the checkout to check the enrolled mailbox and
   provider. For Gmail, save the connector's original from that mailbox. For Outlook, use the designated mailbox's
   Download as EML or `navigator mail save <message-id>`. Put the bytes under the checkout's ignored `mail/`.
2. Run `navigator mail parse mail/<dated-name>.eml`. For a saved copy without Gmail thread metadata, supply a verified
   `--gmail-thread-id` when available. The Communication links to the original document. Each attachment is filed as its
   own internal document, and a file already on the Project is linked instead of filed twice. Use
   `navigator mail backfill --dry-run` for messages saved earlier.
3. Before opening an attachment, run `navigator project index --json` for its summary, or
   `navigator project search --semantic '<question>'` for the page that answers a question. A new document appears
   within a few minutes.
4. Review the dated pointers under `blobs/mail/`. Check the evidence source and keep visibility internal unless the
   lawyer explicitly chooses to share the complete original with the client.
5. Run `navigator project gate` and include the pointers in the Project pull request. Keep the raw message under the
   ignored `mail/` directory. Other authorized checkouts retrieve the bytes with `navigator project sync` under
   `documents/Mail (Correspondence)/`.
6. Archive the message. Follow **Archive the message** below. Processing is unfinished while the message is still in
   the inbox.

Prepare any outgoing email as a draft for lawyer review.

## Archive the message

Archiving is the last step of every message an agent files or finds already on file. It needs no separate request.

1. Archive once the filing reads back: the Communication, the internal document, and its dated pointer on the
   Project's `main`. `navigator mail parse --land` reports when a Gmail thread is ready. For a message already on file,
   read back the existing filing first.
2. Follow the provider from `navigator mail route`. For Gmail, use the Gmail connector: remove only the `INBOX` label
   from the filed message with `unlabel_message`. Use `unlabel_thread` only when every non-draft message in the thread
   is filed. For Outlook, archive in the designated mailbox. Never trash, delete, or mark as spam.
3. Read the labels back. Record the message as archived only after the readback shows `INBOX` gone.
4. Leave a message in the inbox only for a stated reason: its Project or filing is unverified, the filing failed, it
   awaits the lawyer's routing decision, or the lawyer asked to keep it there. Report each one with its reason and next
   action.

For Project terms, follow the **Find the term first** section of `AGENTS.md`.
