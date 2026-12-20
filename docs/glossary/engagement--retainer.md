---
title: "Engagement / Retainer"
description: "Engagement / Retainer is the client-English synonym for a Notation bound to a Project."
---

Client-English synonym for a **[Notation](../notation.md#notation) bound to a Project**. An Engagement is what the firm
sells; running one means creating a Notation, walking its Questionnaire, advancing its Workflow, and rendering its
document. A **Retainer** is an Engagement whose bound Template is an onboarding letter; a [Scope
Amendment](scope-amendment.md) records later work, and the [retainer intake workflow](../retainer_intake.md) leads to
lawyer review and signature. Client copy says Engagement and Retainer; the schema and workflow runtime say `Notation`.

Code: `workflows::notation_session::enforce_engagement_first`, `rules::kind::Kind::opens_a_matter`,
`workflows::notation_session::start_notation`.

- **The engagement is a matter's first Notation.** The [Project](project.md) opens first (`navigator project create`
  seeds client and lawyer participation); the engagement is then created on it like any Notation. Accepting an ARAG or
  LegalEASE referral opens the Project and its [Legal Plan Onboarding](legal-plan-onboarding.md) Notation.
- The self-serve doors (`web`'s project-scoped create route and the CLI) enforce this at create time: a first Notation
  must be a template whose declared `kind` opens a matter (see
  [Onboarding](../../templates/notations/neon_law/onboarding__letter.md) and [`docs/frontmatter`](../frontmatter.md)).
  An open Project with no Notations is a pitch and may instead start with an offboarding letter, so it can close without
  an engagement. Later Notations may be any kind.
- Projects whose stored code begins with `navigator` are exempt and may start with a working Notation. Authorization and
  the evidence needed to mark an engagement signed still apply.
- **[Navigator MCP](navigator-mcp.md) is not bound by the rule**: it is lawyer-directed, and opens notations through
  the policy-free `start_notation`, so an attorney may bind a filing or letter first. It is constrained by authorization
  instead: the actor must be a lawyer in scope for the Project (`store::projects::can_access_as_lawyer`), and the
  respondent is always the Project's client-side DRI.
