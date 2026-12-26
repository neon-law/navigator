---
title: "Credential"
description: "A Credential records a Person’s licensure in a Jurisdiction."
---

A [Person](person.md)'s licensure in a [Jurisdiction](jurisdiction.md) — pairs a Person with a Jurisdiction and a
state-issued `license_number`. The pair `(person, jurisdiction)` is unique so the same attorney can't be double-listed
under one jurisdiction.

Code: `store::credentials::Credential`, `store::credentials::grant`.

- Schema and queries: [`store::credentials`](../../store/src/credentials.rs) —
  [`store/postgres/schema.sql`](../../store/postgres/schema.sql)

A bar admission can record an active, inactive, or unknown status and an optional HTTPS license URL. A historical
Credential without a recorded status reads as unknown. An inactive admission is unavailable for counsel blocks.

Use `navigator counsel credential --state <code> --number <number> --status active --license-url <url> --host <host>` to
save your admission. An Owner or an Admin of the lawyer's Firm can select that lawyer with `--person <uuid>` . The
update replaces the record for that Person and Jurisdiction. An omitted license URL clears the stored URL.

The table is `credential`.

Schema: [`credential`](../../store/postgres/schema.sql).
