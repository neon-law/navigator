---
title: "Contact Preference"
description: "How a Person prefers to be reached: by phone, by text or by email."
---

A [Person](person.md)’s preferred way to be reached: `phone`, `text` or `email`. A matter’s Contacts tab and the firm’s
Contacts page show it on each contact, beside the Person’s phone and email, and the tab’s Add and Edit forms set it. A
Person has at most one, and none means no preference is recorded. It grants nothing and is read only on the firm side.

Code: `store::contact_preferences::set`.

The table is `person_contact_preference`.

Schema: [`person_contact_preference`](../../store/postgres/schema.sql).
