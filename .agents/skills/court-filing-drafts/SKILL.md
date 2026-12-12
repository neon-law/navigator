---
name: court-filing-drafts
description: >-
  Mark every draft of a court filing counsel will sign, clear the marks to finalize it, and check it against the court's
  paper rules. Also sets the layout every court filing skill uses for those rules. Use when drafting, exporting, or
  finalizing a stipulation, motion, declaration, answer, or proposed order, or when writing a court's filing skill.
---

# Court filing drafts

Before naming a record or UI concept, follow **Find the term first** in `AGENTS.md`.

Every draft of a court filing counsel will sign carries the marks below, so it reads as a draft at a glance. They come
off only at finalizing.

## Draft marks

- **Counsel signature.** Each counsel signature line reads an italic `/s/ DRAFT`, with `DRAFT` in capitals and
  highlighted yellow. It sits directly on the signature rule, drawn as the name paragraph's bottom border, never on an
  underscore line.
- **Empty dates.** Every empty date is highlighted yellow, such as `DATED this ___ day of ________, 20__`.
- **Other open items.** A tentative date or a fact to confirm is highlighted yellow.
- **The judge's lines.** On a proposed order, the judge's signature and date lines stay plain and blank.

## In a notation

Write new filings as Notations and render the Draft PDFs in Navigator. Keep received court PDFs and signed exhibits as
evidence. Keep the Draft in review and report any court format the renderer cannot produce.

Write each counsel signature as `<!-- counsel-signature -->` in its own paragraph. Collect a date through the
questionnaire, as a `{{placeholder}}`. Write the judge's lines as plain text with a rule, such as `DISTRICT COURT JUDGE:
______________`.

```bash
navigator notation word --preview drafts/<code>.md --out "documents/Work Product/drafts/<code>.docx"
navigator notation pdf --preview drafts/<code>.md --out "documents/Work Product/drafts/<code>.pdf"
```

A preview draws the counsel signature as italic `/s/ DRAFT` on its rule, with `DRAFT` highlighted, and highlights each
unanswered placeholder and open drafting marker. The judge's plain lines stay untouched.

A final render, without `--preview`, refuses any unanswered placeholder or drafting marker. It signs each counsel
signature as italic `/s/ <name>` on the same rule, from `matter.counsel.name` in `navigator.yaml`.

## Finalizing

1. Accept or reject every tracked change, and remove every highlight.
2. Replace each `/s/ DRAFT` with an italic `/s/ Name`. Sign another attorney's name only with that attorney's written
   authorization.
3. Fill counsel's dated lines. Leave the judge's date blank.
4. Keep `[PROPOSED]` in a proposed order's title, unless the court's paper rules call for a copy without it.
5. Remove every placeholder.
6. Check the paper against the court's **Court paper rules** section, rule by rule.

## Court paper rules

Each court's filing skill carries one section, `Court paper rules`, so a drafted paper comes out in that court's form
the first time. Statewide rules the court applies go in it too, so one section is the whole checklist. Its subsections
come in this order; omit one only when no rule exists, and say so under Unverified:

1. **Paper and margins**: size, sides, margins, color, page limits, page counts.
2. **Caption**: what the caption holds and where.
3. **Footer**: what every page's footer holds.
4. **Signature block**: signer, bar number, date, typed name, e-signature.
5. **Citations**: the jurisdiction's citation format and reporter preference.
6. **Proposed orders**: labels on the filed copy and the copy presented to the judge.
7. **Working copies**: when, where, and how marked.
8. **Shortened time**: the rule, its papers, and ex parte presentation.
9. **Filing window**: motion deadlines, filing hours, service timing, and fees.
10. **Unverified**: anything not read from a primary source, stated as an open item, never as a rule.

Write each rule so a reviewer can check it against the paper: one requirement, its value, and a linked pinpoint citation
such as `LCR 6(g)`. Mark "recommended, not required" where the rule only recommends. Give the date the source was read
and its effective date.

Verify before writing. Read the rule from the court's current published text, prefer the newest effective version, and
cite the version read. A rule's lettering can change between versions; a stale PDF or an earlier citation is not
authority for the current one. When two published copies disagree, follow the one with the latest effective date, and
name the other as stale in the section.

Before drafting, read the court from `matter.court` in the Project's `navigator.yaml` and load that court's filing
skill. Its Court paper rules apply to the draft from the first line.

When a rule can be checked from the matter and the notation, put it in the renderer, keyed on the court, and say so at
the top of the section. A final `notation pdf` or `notation word` then refuses a paper that breaks it, so the rule holds
without anyone remembering it.

`clark-county-wa-efiling` is the reference module. Its renderer checks are the page count and the PROPOSED labels on a
filed order and its Presentation Copy.
