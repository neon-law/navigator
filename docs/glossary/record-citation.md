---
title: "Record citation"
description: "A point in a draft that names where a record says it: a page and line, a paragraph, or an exhibit page."
---

A point in a draft that names where a [record document](authority.md) says what the draft says it says: `Complaint at
4:12–19` (page and line), `Roe Declaration paragraphs 6–8`, `Exhibit A at 3`, or a shorthand (`Id.`, `Ibid.`, `supra`)
that leans on an earlier citation in the same draft. The cite-check view renders the draft beside the cited record page
and marks each citation with its check result, as [Authority use](authority-use.md) does for a drafted assertion.

Code: `views::record_citation::RecordCitation`, `views::record_citation::CitationParser`,
`webapp::components::citation_highlight::CitationHighlight`.

- The parser walks a draft once and returns citations in reading order, each with its character span, the typed record
  it names, its sentence, and the document it resolved to. Names are matched by drafted shape (capitalized words,
  optionally joined by `of`) and resolved through the matter's alias table, so no [Matter](matter.md)'s spellings are
  hardcoded.
- A shorthand with no earlier citation is **flagged for review, not rejected**; the lawyer decides. A name that matches
  no document stays unresolved and unlinked, never guessed.
- The Citation highlight shows the cited passage on the archived page and can open the exact Forgejo commit and file in
  the matter repository or Firm Library. Court date review uses it for the matter record and filed Authorities; see
  [Review court dates](../deadline-proposals.md).
