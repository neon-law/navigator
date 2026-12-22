---
name: email-draft
description: >
  How to write an email for the lawyer: a client update, a reply in a thread, a cover email for a document, or any
  message written on the lawyer's behalf. Trigger whenever creating or updating a draft or reply. Covers the ending (no
  sign-off, because Gmail adds the signature), structure, threading, and attachments. The lawyer's own voice is a Firm
  fact in the Firm's companion skill. Read `navigator mail route` before choosing Gmail or Outlook.
---

# Writing email for the lawyer

Every message is an unsent draft. The lawyer reviews and sends it. Read the Firm's companion skill for the lawyer's
voice; without one, read a few recent messages in `in:sent` before drafting anything long.

For a Project, read `navigator mail route --project <code> --host <host>` and use the enrolled mailbox. Use the Gmail
connector for Gmail. In Microsoft 365, prepare and reopen the draft in the designated Outlook mailbox.

## Invite a client to call or text

Use the signed-in lawyer's mobile Person Phone when the draft invites the client to reach the lawyer directly. For a
connector draft, resolve the lawyer with `navigator site whoami --host <host>`. Then read the lawyer's Person Phones.

```bash
navigator site person show --email <lawyer-email> --host <host>
```

In a body file for `navigator mail draft`, use `{{lawyer_mobile}}`. If the mobile number is missing, flag it for the
lawyer's review. The office number belongs in the counsel block.

## The default signature closes every email; no sign-off

- Every `create_draft` call passes `includeSignature: true`, so the draft carries the account's default signature.
- `update_draft` cannot add a signature. To change a draft that lacks one, create a new draft with
  `includeSignature: true` in the same thread, then delete the old draft.
- Do not end with "Thanks!", "Best,", "Cheers," or any other sign-off line. The body ends on its last substantive
  sentence, usually the ask, and the signature follows.
- Do not type the signature, paste it from an earlier message, or end the body with `--`; that prints it twice.
- **Never add or edit the Gmail signature by hand.** Apply it through the connector's `includeSignature: true`.
  If the connector leaves the draft unsigned, tell the lawyer, who adds the signature in Gmail.

## Structure

- Short, plain sentences. Answer the reader's worry first, then the substance, then the asks.
- No legalese, no hedging stacks, no Markdown in a plain-text body.
- State the fact or the ask, cite a rule by number without explaining it, and never argue, recap history, or preview
  strategy to opposing counsel. Tell a vendor what to do.
- Topic by topic: a bold one- or two-word heading (pass `htmlBody` with `<b>`), then one short paragraph.
- Asks go last, as a numbered list under a short heading such as **Before you sign** or **What I need**.
- Short is not vague: a notice still carries what the rule requires, such as an ex parte's relief, date, time, and
  place.
- When the reader is a counterparty without a lawyer, say plainly whom the lawyer represents.

## Cover email for a document

- One line saying what is attached and what it replaces.
- One bold heading per point the client raised, answered in a sentence or two, in the client's own order.
- Name any assumption the document makes (governing law, conversion, dates) so the client can confirm it.
- End with the numbered asks.

## Threading

Reply inside the existing thread: pass the latest message's id as `replyToMessageId` and keep the original recipients
and cc. When a draft already exists in the thread, replace it rather than creating a second one, and keep the quoted
history. Create a draft and never send.

## Attachments

- The Gmail connector takes attachments only as inline base64 typed into the call, which cannot be checked against
  the file on disk. Do not attach a contract or other client document that way.
- For Outlook, `navigator mail draft --attach <path>` reads and verifies local file bytes. Use the signed-in
  Outlook mailbox and reopen the unsent draft.
- When Gmail cannot attach the file directly, leave the draft without the attachment. Copy the file to
  `~/Downloads` under a client-facing name (`<Client> - <Document> - <Counterparty>.docx`), confirm it matches the
  rendered source byte for byte, open it, and tell the lawyer to drag it in.
- `update_draft` drops every attachment that the call does not resend. Updating the body of a draft that has an
  attachment removes the attachment.
