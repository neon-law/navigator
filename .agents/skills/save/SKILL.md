---
name: save
description: >-
  Save a Gmail message and its attachments into the Project, land the change with push-changes, and archive the message.
  Trigger on "/save <link>" or a bare link that begins with https://mail.google.com/ and carries no other instruction.
---

# Save a message

Follow the **Find the term first** guidance in `AGENTS.md` when naming Project concepts.

Save the message, land it, and archive it; nothing more. Do not classify it, record Deadlines, update logs, or draft a
reply. Use the workspace `message-processing` skill when the lawyer asks to process or review a message.

1. Work from the Project checkout root. If the message belongs to a different Project, ask before writing.
2. Run `navigator mail parse '<gmail web URL>'`. It files the original `.eml` and each attachment as internal documents,
   writes their dated pointers beside each other, and reuses documents already held, so a retry is safe.
3. Review the new pointers. Keep visibility internal unless the lawyer explicitly shares the original with the client.
   Run `navigator project gate`.
4. Follow [push-changes](../push-changes/SKILL.md) to land the pointers. Name the message by date and kind in the change
   description, never by a client's name or address.
5. Once push-changes reports the change landed, archive the message as the `message-processing` skill's **Archive the
   message** section describes.

Report the subject, sender, and date, each filed document, the push-changes result, and the archive readback. Name
anything that failed, and any message left in the inbox with its reason.
