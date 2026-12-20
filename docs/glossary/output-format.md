---
title: "Output Format"
description: "An Output Format is the frame a notation renders in, set by its output key or its Notation Kind."
---

The frame wrapped around a rendered notation: the template's own `output:` value, else the default its [Notation
Kind](notation-kind.md) derives, else plain. There is no `--format` flag. Rule `N109` accepts exactly the values below,
so a misspelling fails validation instead of falling back to plain.

Code: `pdf::format::OutputFormat`, `rules::f109::F109OutputFormat`.

- *(omitted)* / plain — Unadorned page, one-inch margins, no firm marks. Never declared: omitting `output:` on a kind
  whose default is plain is how a template selects it. Default for: `will`, `trust`, `directive`.
- `letter` — The firm letterhead (logo, firm name, contact line, rule) over airy geometry, with the date,
  recipient, `Re:`, salutation, closing, enclosures, and `cc:` blocks. Default for: `letter`, `onboarding`,
  `offboarding`, `memo`.
- `client_letter` — The same letter geometry and blocks with **no letterhead**, for a letter sent in the client's own
  name. Declare it on a `kind: letter` template. Default for: nothing; always declared.
- `contract` — An executed instrument: no letterhead, denser leading, visible heading hierarchy, unbreakable signature
  tables, and no numbering of its own. `agreement` is its retired spelling and still parses. Default for: `agreement`.
- `pleading` — Court paper with no letterhead: the standard numbered pleading paper unless the template's
  `jurisdiction:` and the matter's court select a verified frame, or its `pleading_frame:` names one. `navigator
  notation frame` prints the choice. Default for: `pleading`.
- `form` — Not typesetting: an AcroForm fill of an official government form. Requires `form:` and `origin_url:`, and
  those keys are allowed on no other output. Default for: `filing`.
- `resume` — Dense geometry for one or two pages, no letterhead, tight list spacing, and everything above the first `##`
  section (the `#` name and its contact line) centered as the header. Default for: `resume`.

`navigator notation kinds` prints each kind's default frame.
