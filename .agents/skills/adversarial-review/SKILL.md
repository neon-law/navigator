---
name: adversarial-review
description: >-
  Red-team and rewrite a pleading, motion, brief, or letter-motion before filing. Argue the other side, draft the
  denial, consult the Legal Council, then rewrite in the Subramanian style. Use when drafting or revising court papers.
---

# Adversarial review

Before naming a record or UI concept, follow **Find the term first** in `AGENTS.md`.

Attack our own paper before opposing counsel and the court do, then rewrite it so the attack fails. This review shapes
the draft. The attorney of record still decides whether it is filed, through [[litigation-filing-review]], and the draft
keeps its marks from [[court-filing-drafts]] until then.

Keep every pass in the matter workspace. Client names, matter facts, record excerpts, and work product never enter this
repository, a PR, or an external planning surface.

## 1. Read the record first

Read the operative pleading, the docket, the cited declarations and exhibits, and the judge's individual practices. Open
and verify every authority through [[legal-authority]]. Never review from memory or a summary. Batch missing facts into
one question to the lawyer.

## 2. Write the other side's brief

Write the strongest opposition a capable adversary would file, in no more than a page:

- the element we have not pleaded or proved, by number;
- the adverse authority we did not cite, and the procedural history we did not disclose;
- each factual statement without a pinpoint to `Dkt. __ ¶ __` or an exhibit page;
- each mismatch between the relief in the brief and the proposed order.

Argue only what the record and current law support. A weak attack teaches nothing.

## 3. Write the shortest denial

Draft the order a busy judge would enter to deny us, in the house style below. If it can be written in three paragraphs,
the draft has a hole. Name the hole: a missing element, authority, proof, notice, or proposed-order term.

## 4. Consult the Legal Council

Convene [[legal-council]] on the opposition and the denial, following `docs/agent-decision-councils.md`. The pleading
bench is Capricorn and Scorpio, then:

- ♈ Aries, trial attorney: does page one win the motion?
- ♊ Gemini, appellate attorney: which sentence carries two meanings, or overstates a holding?
- ♍ Virgo, tax attorney: is every cite, date, rule number, and word count exact?

Each voice answers one finding from steps 2 and 3 in one sentence, or passes. Scorpio owns candor: an adverse
controlling authority gets cited, and a fact we cannot prove comes out. Capricorn closes with the fixes in priority
order, or a named go/no-go for the lawyer.

## 5. Rewrite in the Subramanian style

Rewrite the paper to the standard set by the opinions of Judge Arun Subramanian of the Southern District of New York. It
is a drafting lens: we copy no prose, and we claim no endorsement. Write the way a judge who decides quickly wants to
read.

- **Open with the case and the answer.** The first sentence says what the dispute is about and what we ask for. The
  second says why the court should grant it.
- **Make headings holdings.** "Plaintiff lacks standing," not "Standing." A reader of the table of contents knows the
  argument.
- **Use short sentences and plain words.** One idea a sentence. Ordinary words over Latin. Begin with "But," "And," or
  "So" when that is the clearest transition.
- **Pin every fact.** Each factual sentence ends with its record cite, such as `Dkt. 12 ¶ 4` or `Dkt. 33-1 at 137:14`.
- **Make it concrete.** Give the number, the date, the distance, the dollar amount. A comparison the reader can picture
  beats an adjective.
- **Meet the best counterargument by name.** State the other side's strongest point fairly, then say in one paragraph
  why it fails.
- **Say what we are not asking for.** A short "to be clear" sentence closes off the reading that would make the court
  hesitate.
- **Close with "In short."** One paragraph restates the answer. The conclusion then states the exact relief.
- **Stop.** Cut every sentence the argument survives without. Shorter than the word limit is the goal, not the limit.

Study these opinions before the rewrite. Each is a global Authority in Navigator, with its full text archived there:

- Mercedes v. Rest. Mgmt., Inc., No. 25-cv-5535 (AS) (S.D.N.Y. May 4, 2026)
  ([opinion](https://law.justia.com/cases/federal/district-courts/new-york/nysdce/1:2025cv05535/645292/20/)): three
  pages; case and answer in the first sentence; a holding as the heading; one concrete comparison decides it.
- Sanchez v. S&P Global, Inc., No. 23-cv-576 (AS) (S.D.N.Y. Dec. 4, 2023)
  ([opinion](https://law.justia.com/cases/federal/district-courts/new-york/nysdce/1:2023cv00576/592835/52/)): dollar
  amounts and transcript pinpoints carry the facts; "to be clear" says what the denial does not mean.
- Bryant v. Buffalo Exch., Ltd., No. 23-cv-8286 (AS) (S.D.N.Y. Aug. 6, 2024)
  ([opinion](https://law.justia.com/cases/federal/district-courts/new-york/nysdce/1:2023cv08286/606643/55/)): an adverse
  reading conceded, then answered; the conclusion restates the reasoning in plain sentences.

## 6. Check the court's own rules

Read the assigned judge's current individual practices and the local rules before the rewrite is final. When the
assigned judge is Judge Subramanian, his civil practices include these requirements; confirm them against the current
version:

- letters and letter-motions run 1,200 words at most;
- relief, including an extension, goes by letter-motion, not a stipulation or a proposed order, and an extension
  request carries the six facts the practices list;
- an amended or corrected filing, and a motion to amend, carries a redline against the operative version;
- a motion to dismiss names the elements not plausibly pleaded and attaches a non-argumentative element chart, and the
  opposition's chart points to complaint paragraphs;
- counsel personally confirms every authority and record cite, however it was researched.

## 7. Hand off

Report the opposition's points, the denial's hole, the council's fixes, and the rewritten draft, in that order. Then run
[[litigation-filing-review]]. The attorney of record decides: approved for filing, changes required, or do not file.
