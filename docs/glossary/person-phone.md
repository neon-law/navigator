---
title: "Person Phone"
description: "A Person Phone is one of a Person's phone numbers, normalized to E.164 with a label and a primary flag."
---

A single phone number belonging to a [Person](person.md), stored as one row in the `person_phone` table. The number is
normalized to E.164 — a leading `+`, then 8–15 digits — at the write boundary by `store::person_phones::normalize_e164`,
so every reader, including the [Member Contacts](member-contacts.md) sync, sees one spelling. A bare number without a
country code is read as North American (ten digits, or eleven opening with the US country code); anything else without a
`+` is refused rather than guessed at.

`site import person` accepts a `phone:` primary-mobile shorthand and a `phones:` list with `number`, `label`, and
`primary` on each entry. An import without `--overwrite` adds new numbers and preserves the Person's saved numbers and
primary designation. `--overwrite` also updates the label and primary flag of a matching number.

`navigator site person phone add --email <email> --phone <number> --label mobile` adds a number to an existing Person.
Use `--dry-run` to preview the addition. The command reads the number back after saving it and prints
`navigator project setup --all`, the command that syncs Member Contacts before its scheduled run. To see all saved
numbers in primary-first order, run `navigator site person show --email <email>`.

Use the primary email for a Person a [Project Reference](project-reference.md) names on a Project where you participate
as a lawyer.

`label` is a closed vocabulary — `mobile`, `work`, `home`, `fax`, `other` — validated by the store. `is_primary` marks
the one number a filing or a callback uses first: at most one row per Person carries it, enforced by store convention
(`store::person_phones::set_phone` demotes the others in the same transaction and is the only writer). The first number
a Person gets is primary whether or not the caller said so.

Use [`store::person_phones`](../../store/src/person_phones.rs) to read and write phone entries. The legacy free-text
`person.phone` column on the Person row itself stays what it was for older surfaces; `seed_from_legacy_phone` lifts that
single value into the structured list — as the primary mobile — the first time a Person's phones are updated, guarded so
a Person with structured rows or an unnormalizable legacy value is left alone rather than silently migrated.

The table is `person_phone`.
