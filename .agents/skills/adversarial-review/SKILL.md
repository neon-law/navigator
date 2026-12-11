---
name: adversarial-review
description: >-
  Red-team and rewrite pleadings, motions, briefs, and correspondence to opposing counsel. Argue the other side, test
  what a judge or opposing lawyer could reject, and review prose and Clause references before rewriting.
---

# Adversarial review

Before naming a record or UI concept, follow **Find the term first** in `AGENTS.md`.

Attack our own paper before opposing counsel and the court do, then rewrite it so the attack fails. This review shapes
the draft. The attorney of record decides whether to file a court paper through [[litigation-filing-review]]. Keep its
marks from [[court-filing-drafts]] until then. For a `kind: letter` Draft addressed to opposing counsel, use the letter
steps below and leave the revision for the lawyer to review and send.

Keep every pass in the matter workspace. Client names, matter facts, record excerpts, and work product never enter this
repository, a PR, or an external planning surface.

## 1. Read the record first

Read the operative pleading, docket, cited evidence, and applicable individual practices for court papers. For a letter,
read the correspondence it answers, the record supporting the request, and any response deadline. Open and verify every
authority through [[legal-authority]]. Batch missing facts into one question to the lawyer.

## 2. Write the other side's argument

For a court paper, address these points in the strongest opposition you can draft in one page.

- the element we have not pleaded or proved, by number;
- the adverse authority we did not cite, and the procedural history we did not disclose;
- each factual statement without a pinpoint to `Dkt. __ ¶ __` or an exhibit page;
- each mismatch between the relief in the brief and the proposed order.

Argue only what the record and current law support. For a letter, test each factual premise, requested action, and
response deadline against the underlying communications and governing authority.

## 3. Write the shortest denial or refusal

For a court paper, draft the order that would deny the requested relief. If it can be written in three paragraphs, the
draft has a hole. Name the missing element, authority, proof, notice, or proposed-order term. For a letter, draft the
shortest credible refusal opposing counsel could send and identify the missing support that makes it possible.

## 4. Consult the Legal Council

Convene [[legal-council]] on the opposition and the denial or refusal, following `docs/agent-decision-councils.md`. The
pleading bench is Capricorn and Scorpio, then:

- ♈ Aries, trial attorney: does page one win the motion?
- ♊ Gemini, appellate attorney: which sentence carries two meanings, or overstates a holding?
- ♍ Virgo, tax attorney: is every cite, date, rule number, and word count exact?

Each voice answers one finding from steps 2 and 3 in one sentence, or passes. Scorpio checks that the draft cites
adverse controlling authority and removes unsupported facts. Capricorn closes with the fixes in priority order or a
decision for the lawyer.

## 5. Review the prose and Clauses

Before rewriting, use these checks and give the original Draft line or range for each finding.

- Bold run-in headings and bullet lists in correspondence that calls for paragraphs.
- Isolated closers or final paragraphs that repeat the point.
- Formulaic contrasts, rhythmic groups of three, and repeated sentence lengths.
- Inflated or empty words such as "crucial," "robust," "notably," and "seamless."
- Chains of em dashes and rhetorical questions that substitute for an assertion.
- Paraphrases missing an element or condition, and quotations missing a source pinpoint.

For each paragraph of standard wording, search the Firm Library first and then the bundled library. Match the Draft's
kind and check legal effect, version, and required inputs. Where the match preserves the approved wording, declare the
pinned version and bindings under `clauses:` and use its `{{> alias}}` reference. Follow [[extract-clauses]] and verify
the expanded paragraph. If no version fits, report the paragraph's lines, proposed Clause code, kind, and inputs and
leave its wording in place for the lawyer. Look for recurring preservation, reservation of rights, non-waiver,
inspection, representation, and settlement-notice language.

## 6. Rewrite in the Subramanian style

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
- **State the exact relief.** For correspondence, end with the specific response or next action and its deadline.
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

## 7. Check the court's own rules

For opposing correspondence, skip this step. For court papers, read the local rules and current individual practices
before finalizing the revision. When the assigned judge is Judge Subramanian, his civil practices include these
requirements; confirm them against the current version:

- letters and letter-motions run 1,200 words at most;
- relief, including an extension, goes by letter-motion, not a stipulation or a proposed order, and an extension
  request carries the six facts the practices list;
- an amended or corrected filing, and a motion to amend, carries a redline against the operative version;
- a motion to dismiss names the elements not plausibly pleaded and attaches a non-argumentative element chart, and the
  opposition's chart points to complaint paragraphs;
- counsel personally confirms every authority and record cite, however it was researched.

## 8. Hand off

Report the opposition's points, the denial or refusal, the council's fixes, the line-specific prose and Clause findings,
and the revised Draft. Run [[litigation-filing-review]] for court papers. Keep opposing correspondence draft-only.
