---
title: "IOLTA Account"
description: >-
  A local mirror of one pooled trust bank account for a jurisdiction.
---

The pooled account holding client funds for matters governed by one [Jurisdiction](jurisdiction.md). Navigator mirrors
the pooled bank account; the [Journal Entry](journal-entry.md) records the Firm's authoritative accounting.

Code: `store::iolta_accounts::IoltaAccount`, `store::iolta_accounts::for_jurisdiction`.

The table is `iolta_account`.

Schema: [`iolta_account`](../../store/postgres/schema.sql).
