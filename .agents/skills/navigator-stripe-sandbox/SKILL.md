---
name: navigator-stripe-sandbox
description: Test Navigator invoices against two Stripe sandbox accounts using Secret Manager credentials.
---

From a reviewed Navigator worktree, set `NAVIGATOR_STRIPE_SANDBOX_PROJECT` to the Google Cloud project that holds the
sandbox secrets. Run the provider test when Stripe integration verification is in scope.

```bash
.agents/skills/navigator-stripe-sandbox/test-invoices
```

The launcher uses the current gcloud identity to fetch the latest `STRIPE_NEVADA_APP_KEY` and `STRIPE_OPERATING_APP_KEY`
versions. The identity needs Secret Manager Secret Accessor on both secrets. The launcher passes the keys directly to
the selected test binary. The test creates and cleans up synthetic Stripe billing objects and verifies that the two
accounts are distinct. Navigator Firm settings manage the web application's credentials.
