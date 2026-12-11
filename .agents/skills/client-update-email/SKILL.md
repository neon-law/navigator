---
name: client-update-email
description: Draft client status emails with verified progress, next steps and the lawyer’s booking invitation.
---

# Client update email

Read the current thread and the Project record. Use the client's preferred name and the Firm's voice. Choose an opening
that fits the occasion and the client's circumstances. A simple wish for a good week works when no occasion is known.

Hey {client_name},

I hope you {contextual opening}.

So far, {one short paragraph on what happened and what the Firm completed. Attribute facts still awaiting verification}.

Next, {one short paragraph on who acts next, what decision or document is needed, and any verified date and time zone}.

Please contact us if you have any questions. You can also book a time with me here: {booking_calendar}.

Read the signed-in lawyer’s Booking Link from `navigator site whoami --host <host>`. If it is empty, omit the booking
invitation and flag the missing link for the lawyer. Keep substantive terms and specific questions when revising an
existing draft. Preserve the recipients, thread, signature, attachments and quoted history. Read the draft back before
reporting it ready for review.

When asking the client to call or text the lawyer directly, use the signed-in lawyer's mobile Person Phone. Follow the
[email-draft skill](../email-draft/SKILL.md#invite-a-client-to-call-or-text). Flag a missing mobile number.

The Gmail MCP connector is the only way agents touch Gmail. Use the owning Firm's Outlook draft workflow for Microsoft
365 matters. Every message remains an unsent draft for the lawyer to review and send personally.
