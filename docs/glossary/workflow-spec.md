---
title: "Workflow Spec"
description: "A Template's parsed workflow graph with required BEGIN and END States."
---

The parsed form of a [Template](template.md)'s `workflow:` block — a set of named States, transitions keyed by event,
with `BEGIN` and `END` required. Produced once at boot from the template frontmatter; reused for every Notation of that
Template. See [`workflows::spec`](../../workflows/src/spec.rs).

Code: `workflows::spec::WorkflowSpec`.
