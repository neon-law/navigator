---
title: "Profit Digest"
description: >-
  An optional daily Slack post of the receiving Firm's Projected Contingency Cash and Outcome Calibration.
---

The **Profit Digest** is an optional daily post to the deployment's internal messages channel. The Firm that owns the
channel can enable it in [Firm Integrations](../third-party-integrations.md#scheduled-slack-notifications). It reports
that Firm's [Projected Contingency Cash](projected-contingency-cash.md) and its [Outcome
Calibration](outcome-calibration.md) when the Firm has an open contingent matter. It shows:

- the expected cash, its range, and the change since the previous day's digest;
- the costs advanced that a loss would not recover;
- expected cash for the current quarter and the next three;
- totals by brand and by lead lawyer ([DRI](directly-responsible-individual-dri.md));
- the concentration warning;
- the Brier score, or how many more resolved matters calibration needs;
- a link to the Firm page.

Code: `workflows::dbos_engine::profit_digest::ProfitDigestReport`.

It reads both rollups as the Firm's Admin DRI and only formats them, so it names no Project code, matter, or client. A
day with no open contingent matter posts nothing.

- Workflow: [`workflows::dbos_engine::profit_digest`](../../workflows/src/dbos_engine/profit_digest.rs) · Rollout:
  [DBOS durability](../dbos-durability.md#profitdigest)
