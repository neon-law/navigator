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
each recorded time on the matter's clock, and shows the source Notation when an Answer matches the Project Answer
available when it was recorded.

The table is `answer`.

Schema: [`answer`](../../store/postgres/schema.sql).
