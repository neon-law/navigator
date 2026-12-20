---
title: "Firm Integration Secret"
description: >-
  An encrypted provider credential held for one Firm integration.
---

An encrypted provider credential (Stripe, Notion, Slack, Twilio, and others) held for one [Firm](firm.md) integration,
with its key version, so the integration uses it only within that Firm's scope. Only the Firm's Admin DRI writes one;
the value is never returned after it is saved, and each version records the actor and time.

Code: `store::firm_secrets::IntegrationSecretKind`, `store::firm_secrets::put`,
`store::firm_secrets::put_twilio_auth_token`, `store::firm_secrets::revoke_twilio_auth_token_by_ref`.

- Twilio auth tokens can have several active versions: a [Brand Phone Number](brand-phone-number.md) pins one record,
  and saving another token leaves the pinned one active. `revoke_twilio_auth_token_by_ref` revokes one token within its
  owning Firm; kind-wide revocation disables every active Twilio token for that Firm.
- Every other kind replaces its previous active version when saved.

Setting, listing, and revoking from the CLI, with the Stripe key scopes, is in [Rotating Firm credentials from the
CLI](../third-party-integrations.md#rotating-firm-credentials-from-the-cli); the encryption and resolver boundary is in
[Firm-owned integration credentials](../third-party-integrations.md#firm-owned-integration-credentials).

The table is `firm_integration_secret`.
