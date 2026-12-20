---
title: "Notation Kind"
description: "A Notation Kind is the kind value of a template, which names what it is and picks its default output."
---

The `kind:` frontmatter key names what a Navigator Markdown file *is*. It is the only discriminator: the checker reads
it directly and never infers a family from structure or path. `S103` accepts exactly the 18 values below, and `S104`
flags a file with notation structure that declares none. Not to be confused with a [Letter](letter.md), one piece of
physical mail.

Code: `rules::kind::Kind`, `rules::kind::Kind::default_output`, `rules::kind::declared`.

The fourteen **notation** kinds render to a document; each has a default [Output Format](output-format.md) used when the
template declares no `output:`. The other four are content pages and an engineering intake, never rendered through
`navigator notation pdf`. `navigator notation kinds` prints this table from the checker.

- `letter` — A letter the firm sends on the client's behalf (demand, notice, settlement, closing). Default output:
  `letter`, firm letterhead, even with no `output:`.
- `onboarding` — The engagement that opens a matter and may be its first notation. Default output: `letter`.
- `offboarding` — The firm-signed letter ending a matter; the Project closes when the lawyer confirms delivery. It may
  be a pitch's first notation. Default output: `letter`.
- `memo` — Analytical work product the firm delivers, such as a review memo or opinion. Default output: `letter`.
- `filing` — A document filed with a government body (formation, annual report, tax return, application). Default
  output: `form`, AcroForm fill.
- `pleading` — Court paper filed with a court (complaint, motion, brief). Default output: `pleading`, court geometry
  from `jurisdiction:`.
- `declaration` — A statement in a **party's own voice**, unsworn and given under penalty of perjury. Default output:
  plain, no letterhead; `output: letter` is refused because the party speaks, not the firm.
- `affidavit` — The sworn twin of a `declaration`, executed before a notary or other officer authorized to administer
  oaths. Default output: plain, no letterhead; `output: letter` is refused.
- `agreement` — A private agreement between the client and a third party (employment, contractor, operating
  agreement). Default output: `contract`, no letterhead.
- `will` — A last will and testament. Default output: plain, no letterhead.
- `trust` — A trust instrument. Default output: plain.
- `directive` — An advance health-care directive or durable financial power of attorney. Default output: plain.
- `resume` — A person's resume; needs no `questionnaire:`, `workflow:`, or `jurisdiction:`. Default output: `resume`, no
  letterhead.
- `trial_prep` — An internal trial-preparation Notation whose digest-verified body can supply a lawyer-only
  `stage_list` table and [Argument Exchanges](argument-exchange.md). Default output: plain. Its body is work product;
  the kind catalog does not make it public.
- `event` — A dated public event page under `server/content/events/`. Not rendered.
- `post` — A blog post file; posts themselves are database rows ([Post](post.md)). Not rendered.
- `workshop` — A public workshop or teaching page under `web/content/workshops/`. Not rendered.
- `github` — An engineering intake gathering what a GitHub issue or pull request needs. Not rendered.

Matter page kinds (`review_queue_workbench`, `verifier_split_view`, `matter_status_console`, `docket_deadline_board`,
`document_workbench`, `authority_library`, `discovery_cockpit`, `hearing_console`, `deliverable_package`,
`engagement_billing_records`, `estate_plan_console`, `closing_room`) appear only on a `pages:` entry in a Project's
`navigator.yaml` (see [the gate](../gate.md#declaring-a-matter-page)). Asset-lane kinds (`transcript`,
`inbound_contract`, `certificate_of_naturalization`, `exhibit`, `closed_repository`, `invoice`, `receipt`,
`unclassified`) classify a filed [Asset](asset.md) only. A Markdown file declaring either fails `S103`.
