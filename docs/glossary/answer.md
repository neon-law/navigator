---
title: "Answer"
description: >-
  One respondent's recorded response to one Question.
---

A response to a [Question](question.md), recording the respondent, author, and source. Corrections append another
response; a Notation reads the latest response for its questionnaire state. A later Notation on the same Project reuses
that latest still-valid value as a [Project Answer](project-answer.md).

Code: `store::answers::Answer`, `store::answers::record`.

Firm-side lawyers on the Project see the current Answers and their authorship on the Notation review page and in the
Project's Answers tab. The tab is one table with a Notation column. It shows the newest version of each document, writes
each recorded time on the matter's clock, and marks a reused Answer with the Notation it came from.

The table is `answer`.

Schema: [`answer`](../../store/postgres/schema.sql).
