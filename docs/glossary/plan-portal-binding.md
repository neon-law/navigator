---
title: Plan Portal Binding
description: >-
  A lawyer's saved sign-in for one Legal Plan portal: account, approved origins, and a Keychain reference.
---

A **Plan Portal Binding** records how a lawyer signs in to one [Legal Plan](legal-plan.md)'s provider portal from their
Mac. It names the Firm, plan, provider, portal account, exact approved origins, and an opaque credential reference. The
password is stored only in the macOS Keychain, as an Internet password for each approved host. The password manager
offers it only on those origins. The binding holds no secret.

`navigator legal-plans --firm <firm> portal --plan <plan>` enrolls, opens, and reports a binding. [Legal
plans](../legal-plans.md#sign-in-to-a-provider-portal) describes the workflow. Bindings are stored in
`~/.navigator-plan-portals.json`, mode 0600, or in the file `NAVIGATOR_PLAN_PORTALS_FILE` names.
