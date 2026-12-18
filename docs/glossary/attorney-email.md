---
title: "Attorney Email"
description: "The address a lawyer practices under, kept apart from the email they sign in with."
---

A lawyer-tier [Person](person.md) can record the address they practice under in `person.attorney_email`. Google sign-in
may use one domain while the lawyer practices under the Firm's. The Person's primary `email` stays the sign-in identity;
the attorney email claims no mailbox, so changing it never changes how the lawyer signs in.

When it is set, `navigator counsel block` prints it, and `navigator notation envelope prepare` names the Firm signer at
it when the lawyer is the Project's DRI. When it is empty, both use the sign-in email. `navigator site whoami` labels
both addresses.

```bash
navigator site person set-attorney-email <person-id> --email <address>
navigator site person set-attorney-email <person-id> --email ''
navigator site person show --email <sign-in email>
```

The command reads the saved address back. Below Admin, only the lawyer may change their own.

Schema: [`person`](../../store/postgres/schema.sql).
