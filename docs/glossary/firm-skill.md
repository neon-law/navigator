---
title: "Firm Skill"
description: "A Firm Skill is a private Agent Skill that one Firm shares across its Projects."
---

Store the procedure at `skills/<name>/SKILL.md` in the Firm’s private Forgejo [Firm Rules
Repository](firm-rules-repository.md). For example, a Firm can specify who reviews discrepancies found during document
review.

The Firm opts in by binding its repository. When a signed-in lawyer runs `navigator sync`, Navigator refreshes
`.firm/<firm-slug>/` in the Projects folder and links the skills into checkouts belonging to that Firm. Project
participation determines which matters the lawyer can sync.
