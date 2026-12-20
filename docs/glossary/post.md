---
title: "Post"
description: "A Post is one Brand's article, stored as a database row and presented at /blog on that Brand's host."
---

An article owned by one registered [`Brand`](brand.md). The `post` row is the authority: it holds the article's
Markdown, its schedule, its per-provider captions, and its social links. The Brand's own host lists it at `/blog` and
serves it at `/blog/{slug}`, rendering the stored Markdown through the sanitizer. A [Social
Publication](social-publication.md) records each provider delivery.

Code: `store::posts::Post`, `portal::blog::render_body`, `cli::blog::BlogCmd`.

- A Post is public once it is not a draft and its time has passed, whatever its social delivery outcome; its
  publication time cannot move once public, and a public Post cannot be sent again.
- Copy is enforced where it is written: a kebab-case slug, a one-line title of at most 120 characters, a one-line
  description of at most 200, a body, and captions with no control characters.
- A social link names a provider and the Brand's existing [Social Handle](social-handle.md), never a token, and
  recording one never sends. A link without a permalink stays hidden. Confirmed receipts with a public permalink fill
  providers that have no explicit link.
- A [Brand Seed](brand-seed.md) ([`Post.yaml`](../../store/seeds/neon/Post.yaml)) creates new Posts only and never
  overwrites an existing one.

The publishing calendar and `navigator site blog` commands are in [Publishing a
Post](../social-account-onboarding.md#publishing-a-post).

The table is `post`.
