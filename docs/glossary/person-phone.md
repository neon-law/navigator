---
title: "Person Phone"
description: "A Person Phone is one of a Person's phone numbers, normalized to E.164 with a label and a primary flag."
---

One phone number belonging to a [Person](person.md), normalized to E.164 (a leading `+`, then 8–15 digits) at the write
boundary, so every reader, including the [Member Contacts](member-contacts.md) sync, sees one spelling. A bare number
without a country code is read as North American (ten digits, or eleven opening with `1`); anything else without a `+`
is refused rather than guessed.

Code: `store::person_phones::PersonPhone`, `store::person_phones::set_phone`, `store::person_phones::normalize_e164`.

- `label` is a closed vocabulary: `mobile`, `work`, `home`, `fax`, `other`.
- `is_primary` marks the one number a filing or a callback uses first. At most one row per Person carries it:
  `set_phone`, the only writer, demotes the others in the same transaction. A Person's first number is primary.
- The free-text `person.phone` column is lifted into this list as the primary mobile the first time the Person's phones
  are updated, unless structured rows exist or the value cannot be normalized.

See [People administration](../people-administration.md#phone-numbers) for import and CLI use.

The table is `person_phone`.
