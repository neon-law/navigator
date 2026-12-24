---
name: get-started
description: Use an admitted Navigator account to prepare a Nevada LLC draft or find a legal template.
---

Connect Navigator first. Direct anyone who needs an account to Neon Law's contact page.

For Nevada LLC Formation, ask whether the person wants their personal Project or a participating client Project. For an
existing client Project, use `list_projects` with `participating_only` and let the lawyer choose by name. Pass its
`project_id` to every formation call. If Navigator returns `project_approval_required`, show the approval link and retry
the same call after the user approves the Project in Navigator. Omit the Project ID for a personal draft. Call
`start_formation` after the choice. If Navigator returns several businesses, ask which to resume. Use `resume_formation`
and `answer_formation` with the returned Notation ID. Ask the current question in chat, show its choices, and save the
answer the person gives.

When the draft is ready, share the private PDF link. The person reviews and files it. Offer lawyer review separately.
Self-service is document preparation. Legal advice requires an active retainer for this matter. Requesting review is
free. The person pays only after approving the fee.

Use `list_templates` for other templates and `list_public_pages` for the firm's website pages.
