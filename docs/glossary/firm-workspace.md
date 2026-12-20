---
title: "Firm Workspace"
description: "A Firm Workspace is a private source repository for reusable Firm skills, Drafts, and Clauses."
---

A Firm Workspace keeps a [Firm](firm.md)'s reusable source together. Keep client files and answers in Navigator-managed
stores. The workspace has its own repository root and can sit beside [Project](project.md) checkouts.

```text
workspace/
├── AGENTS.md
├── README.md
├── workspace.yaml
├── skills/
│   └── <skill>/SKILL.md
├── drafts/
│   └── <template-code>.md
└── clauses/
    └── library.yaml
```

Set `kind: firm_workspace` in `workspace.yaml`. An optional `retainer` names a template code. Empty `skills/` and
`drafts/` can each carry a `.gitkeep`. Start an empty Clause library with `{}`. Its populated entries use the same
`code@version` format as the [public Clause catalog](../clauses.md). A skill can carry supporting files inside its own
directory. The root also accepts `.gitignore` and `.github/`.

From the Git root, run `navigator project gate`. The command checks the workspace layout, manifest, and Clause library
offline. It rejects unexpected paths, symbolic links, and a matter manifest in the same checkout. A checkout named
`workspace` without a matter manifest also gets this check, so an omitted `workspace.yaml` is reported.

The [Firm Library](firm-library.md), the Firm's shared catalog, supplies live template defaults.

The [Firm Rules Repository](firm-rules-repository.md) supplies supplemental skills.
