---
title: "Social OAuth Attempt"
description: "A one-use handshake to authorize a Social Account."
---

A short-lived handshake scoped to an actor, [Brand](brand.md), and provider. Navigator stores a hash of state, consumes
it once, and erases the PKCE verifier after authorization. It snapshots the explicitly selected destination. A shared
Facebook Login also snapshots the selected linked Instagram identity; changing a saved selection cannot retarget the
handshake. It contains no [Social Account](social-account.md) credentials.

Code: `store::social_oauth_attempts::SocialOAuthAttempt`, `store::social_oauth_attempts::begin`.

- Schema and lifecycle: [`store::social_oauth_attempts`](../../store/src/social_oauth_attempts.rs) —
  [`social_oauth_attempt`](../../store/postgres/schema.sql)

The table is `social_oauth_attempt`.

Schema: [`social_oauth_attempt`](../../store/postgres/schema.sql).
