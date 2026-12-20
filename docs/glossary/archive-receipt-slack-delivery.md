---
title: "Archive Receipt Slack Delivery"
description: >-
  The delivery record for a verified Iceberg generation’s Slack notice.
---

An Archive Receipt Slack Delivery tracks the operations notice for a verified [Archive Receipt](archive-receipt.md).
Verification queues one delivery per environment and generation ID. DBOS records the Slack message timestamp when it
confirms delivery. The delivery record can change independently of the immutable receipt.

Code: `store::archive_receipts::pending_slack_deliveries`.

The table is `archive_receipt_slack_delivery`.
