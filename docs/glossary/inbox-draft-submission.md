---
title: "Inbox Draft Submission"
description: >-
  An Inbox Draft Submission records one mailbox owner's consent and result for an unsent Gmail reply.
---

An [Inbox Mailbox](inbox-mailbox.md) owner can draft an email reply in the existing Gmail thread. Navigator checks the
mailbox at consent and before creating the draft. The reply stays unsent in Gmail for the lawyer to review.

Code: `store::inbox_draft_submissions::Submission`, `store::inbox_draft_submissions::begin`.

The table is `inbox_draft_submission`. It binds one submission to the Inbox Message, mailbox, actor, and provider
thread. Consent expires after ten minutes. Claiming a submission or returning from an unsuccessful consent clears its
text. Starting another draft clears text left by expired submissions. A replay returns the recorded result or reports
that the result is unknown after an interrupted provider request.
