---
title: "IOLTA Allocation"
description: >-
  One matter's share of a pooled trust withdrawal, applied to one invoice.
---

The part of an [IOLTA Withdrawal](iolta-withdrawal.md) applied to one [Matter Invoice](matter-invoice.md). Its Project
comes from that invoice, so the matter sees its own share of the transfer.

Code: `store::iolta_withdrawals::IoltaAllocation`, `store::iolta_withdrawals::apply`.

The table is `iolta_allocation`.

Schema: [`iolta_allocation`](../../store/postgres/schema.sql).
