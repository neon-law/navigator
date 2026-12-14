# LibreOffice DOCX→PDF fidelity drift report

Generated with the LibreOffice fidelity harness against commit `baf8064d`.

Typst PDFs come from `navigator notation pdf`; the LibreOffice PDFs come from converting the
  `navigator notation word` output with headless soffice. Both renders are previews, so unanswered placeholders survive
  highlighted and exercise the highlight vocabulary in both engines.

Material drift = page-count change, numbered-item sequence change, signature-page change, or a
  character-inventory difference between the normalized text layers (text present in one engine and absent from the
  other). Everything else is recorded but tolerated.

## `pleading-nv-notice`

_pleading fixture, rendered from_
  `cli/tests/fixtures/synthetic_nevada_matter/templates/nevada_notice_of_compliance.md`

- Pages: Typst 1, LibreOffice 1
- Signature page: Typst None, LibreOffice None
- Numbered items: Typst [], LibreOffice []
- Page-break drift: none
- Character inventory (normalized): identical
- Draft banner pages: Typst [1], LibreOffice [] — non-material; the banner is a draft-only frame
  element, and its absence from the converted PDF is a Word-renderer finding
- Highlighted-placeholder pages: Typst [1], LibreOffice [1]

## `pleading-ca-notice`

_pleading fixture, rendered from_
  `cli/tests/fixtures/synthetic_matter/templates/notice_of_compliance.md`

- Pages: Typst 2, LibreOffice 2
- Signature page: Typst None, LibreOffice None
- Numbered items: Typst [], LibreOffice []
- Page-break drift: 'been': page 1 → 2; 'every': page 1 → 2; 'gives': page 1 → 2; 'has': page 1 → 2;
  'met.': page 1 → 2; 'notice': page 1 → 2; 'obligation': page 1 → 2; 'synthetic': page 1 → 2; 'that': page 1 → 2
- Character inventory (normalized): identical
- Draft banner pages: Typst [1, 2], LibreOffice [] — non-material; the banner is a draft-only frame
  element, and its absence from the converted PDF is a Word-renderer finding
- Highlighted-placeholder pages: Typst [1], LibreOffice [1, 2]

## `pleading-ca-rfa`

_pleading fixture, rendered from_ `cli/tests/fixtures/synthetic_matter/templates/rfa_responses.md`

- Pages: Typst 6, LibreOffice 7 — **material drift**
- Signature page: Typst 6, LibreOffice 7 — **material drift**
- Numbered items: Typst ['1', '1', '2', '2', '3', '3', '4', '4', '5', '5', '6', '6', '7', '7', '8',
  '8', '9', '9', '10', '10', '11', '11', '12', '12', '13', '13', '14', '14', '15', '15', '16', '16', '17', '17', '18',
  '18', '19', '19', '20', '20', '21', '21', '22', '22', '23', '23'], LibreOffice ['1', '1', '2', '2', '3', '3', '4',
  '4', '5', '5', '6', '6', '7', '7', '8', '8', '9', '9', '10', '10', '11', '11', '12', '12', '13', '13', '14', '14',
  '15', '15', '16', '16', '17', '17', '18', '18', '19', '19', '20', '20', '21', '21', '22', '22', '23', '23']
- Page-break drift: "month's": page 5 → 6; '13:': page 4 → 5; '14:': page 4 → 5; '15:': page 4 → 5;
  '17:': page 5 → 6; '18:': page 5 → 6; '19:': page 5 → 6; '20': page 3 → 4; '20:': page 5 → 6; '21': page 4 → 5; '21:':
  page 5 → 6; '22': page 3 → 4; … and 152 more drifting words
- Character inventory (normalized): differs — "'", ',', 'A', 'D', 'E', 'F', 'I', 'L', 'M', 'N', 'O',
  'P', 'Q', 'R', 'S', 'T', 'U' — expected while page counts differ (per-page running headers)
- Draft banner pages: Typst [1, 2, 3, 4, 5, 6], LibreOffice [] — non-material; the banner is a
  draft-only frame element, and its absence from the converted PDF is a Word-renderer finding
- Highlighted-placeholder pages: Typst [1, 2, 3, 4, 5, 6], LibreOffice [1, 2, 3, 4, 5, 6, 7]

## `agreement-mutual-nda`

_agreement fixture, rendered from_ `templates/notations/neon_law/mutual_nda.md`

- Pages: Typst 2, LibreOffice 2
- Signature page: Typst 2, LibreOffice 2
- Numbered items: Typst ['I.', 'II.', 'III.', 'IV.', 'V.', 'VI.'], LibreOffice ['I.', 'II.', 'III.',
  'IV.', 'V.', 'VI.']
- Page-break drift: "court's": page 2 → 1; 'Accrued': page 2 → 1; 'Confidentiality': page 2 → 1;
  'Either': page 2 → 1; 'Term': page 2 → 1; 'V.': page 2 → 1; 'actual': page 2 → 1; 'after': page 2 → 1; 'available':
  page 2 → 1; 'continue': page 2 → 1; 'disclosures': page 2 → 1; 'end': page 2 → 1; … and 20 more drifting words
- Character inventory (normalized): identical
- Draft banner pages: Typst [1, 2], LibreOffice [] — non-material; the banner is a draft-only frame
  element, and its absence from the converted PDF is a Word-renderer finding
- Highlighted-placeholder pages: Typst [1, 2], LibreOffice [1, 2]

## `agreement-msa`

_agreement fixture, rendered from_ `templates/notations/neon_law/master_services_agreement.md`

- Pages: Typst 3, LibreOffice 3
- Signature page: Typst 3, LibreOffice 3
- Numbered items: Typst ['I.', 'II.', 'III.', 'IV.', 'V.', 'VI.', 'VII.', 'VIII.', 'IX.', 'X.'],
  LibreOffice ['I.', 'II.', 'III.', 'IV.', 'V.', 'VI.', 'VII.', 'VIII.', 'IX.', 'X.']
- Page-break drift: "court's": page 3 → 2; "other's": page 2 → 1; 'Accrued': page 3 → 2;
  'Administration': page 3 → 2; 'American': page 3 → 2; 'Any': page 2 → 1; 'Arbitration': page 3 → 2; 'Association':
  page 3 → 2; 'Commercial': page 3 → 2; 'Confidentiality': page 2 → 1; 'Data': page 3 → 2; 'Either': page 3 → 2; … and
  102 more drifting words
- Character inventory (normalized): identical
- Draft banner pages: Typst [1, 2, 3], LibreOffice [] — non-material; the banner is a draft-only
  frame element, and its absence from the converted PDF is a Word-renderer finding
- Highlighted-placeholder pages: Typst [1, 2, 3], LibreOffice [1, 2, 3]

**Material drift: YES** across 5 fixtures.
