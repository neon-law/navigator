---
title: "Presentation Copy"
description: >-
  A Presentation Copy is the copy of a proposed order handed to the judicial officer to sign, without the PROPOSED label
  the copy filed with the Clerk carries.
---

The copy of a proposed order a lawyer hands the judicial officer at presentation, in person or electronically. Where a
court's local rule labels filed orders, the Presentation Copy drops the label. Clark County's [LCR 7(b)(2)][clark-lr]
has the filed copy say "proposed" in its caption and footer, and the Presentation Copy in neither.

A notation marks its Presentation Copy with `presentation_copy: true` in its frontmatter. A final export of a Clark
County order checks the labels against it: a filed copy without PROPOSED in `caption_title` and `footer_title` is
refused, and so is a Presentation Copy with it. The court's filing skill carries the rest of its paper rules.

- Check: [`model::pleading::require_court_labels`](../../model/src/pleading.rs) · Frontmatter:
  [`presentation_copy`](../frontmatter.md#notation-template)

[clark-lr]: <https://clark.wa.gov/media/document/232986>
