-- Refresh the two seeded Neon posts in place so unrelated editorial changes survive.
-- Clear the import digest because it describes the previous wording.
DO $$
BEGIN
UPDATE post
SET body_markdown = replace(
        body_markdown,
        $old$copyright. AI-assisted
work is welcome; a merge is not a promise of human review or correctness.$old$,
        $new$copyright.
Contributions made with help from language models are welcome. A merge carries no promise of human review or
correctness.$new$
    ),
    source_digest = NULL,
    updated_at = now()
WHERE brand_key = 'neon'
  AND slug = 'license'
  AND status IN ('draft', 'published')
  AND strpos(body_markdown, $old$copyright. AI-assisted
work is welcome; a merge is not a promise of human review or correctness.$old$) > 0;

UPDATE post
SET body_markdown = replace(
        replace(body_markdown, '## AI as mise en place', '## Language models as mise en place'),
        $old$That's how I think about AI preparing a
matter: assemble the requests, stated dates, missing information, and sources so the lawyer can choose the next step.$old$,
        $new$A language model can help prepare a matter
the same way by assembling the requests, stated dates, missing information, and sources for the lawyer to review.$new$
    ),
    source_digest = NULL,
    updated_at = now()
WHERE brand_key = 'neon'
  AND slug = 'one-message-several-views'
  AND status IN ('draft', 'published')
  AND (
      strpos(body_markdown, '## AI as mise en place') > 0
      OR strpos(body_markdown, $old$That's how I think about AI preparing a
matter: assemble the requests, stated dates, missing information, and sources so the lawyer can choose the next step.$old$) > 0
  );
END $$;
