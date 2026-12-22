---
title: "Notation Run"
description: >-
  A Notation Run is one pass through a Notation's own embedded workflow, with what each state produced.
---

One pass through the workflow a [Notation](notation.md) carries in its pinned Template's frontmatter. The run records
each state it entered and when, who acted (the reviewer is the lawyer whose signed-in session moved it into [Lawyer
Review](lawyer-review.md)), the Draft revision and letterhead Brand its document was rendered from, and what each state
produced: the rendered PDF's digest, the envelope ID, and the signed PDF and Certificate of Completion once signing
completes.

Code: `webapp::notation_run`.

The run page at `/app/lawyer/notations/<id>/run` draws the Notation's own workflow as a flow diagram. Each state is a
node, each transition a labeled edge, and the current state is highlighted. A state the run entered shows its time and
artifact, and the state the next action advances links to it: approve, prepare and send for signature, open the sender
view, or re-render.

Sending is a step of the run. Envelope prepare refuses a render whose Draft or Brand no longer matches its Project.
Re-rendering a stale render with no envelope out supersedes the attempt and opens the next one on the same Draft for the
same client; the superseded attempt stays in the run's history, marked voided or cancelled. The review page and
`navigator site notation status` name the reviewer and the render's source revision and Brand.

- Resolver: [`portal/src/notation_run.rs`](../../portal/src/notation_run.rs)
- Page: [`webapp/src/notation_run.rs`](../../webapp/src/notation_run.rs)
