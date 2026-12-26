---
title: "Firm Skill"
description: "A private Agent Skill shared across a Firm's Projects."
---

Store the procedure at `skills/<name>/SKILL.md` in the [Firm](firm.md)’s private Forgejo [Firm Rules
Repository](firm-rules-repository.md). For example, a Firm can specify who reviews discrepancies found during document
review.

The Firm opts in by binding its repository. When a signed-in lawyer runs `navigator sync`, Navigator refreshes
`.firm/<firm-slug>/` in `~/Navigator` and links the skills into checkouts belonging to that Firm. Project participation
determines which matters the lawyer can sync.
