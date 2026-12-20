---
title: "Gate"
description: "The project gate checks a repository's Markdown, YAML, and seed documents against Navigator's rules."
---

`navigator project gate` checks one recognised repository (its authored Markdown, YAML, and seed documents) against
Navigator's rule set, the same engine `navigator-lsp` runs on every keystroke. Errors fail the run; warnings print and
pass. In a Project repository it is the required check, run by the generated `.forgejo/workflows/gate.yml` on every pull
request; it also validates each committed [Pointer](pointer.md) under `blobs/` and refuses a premature [closing
trailer](closing-trailer.md). `navigator validate [DIR]` applies the same rules to an arbitrary directory.

Code: `cli::commands::run_gate`, `cli::commands::run_validate`.

- It takes no path: it runs only at a repository root with a `README` and `.git`, and refuses anywhere else.
- A Project's `navigator.yaml` `version:` pins the gate release; another installed release runs the pinned one first.
- `--ci` writes no repository content.

Every rule code, the passes, and the workflows are in [Gate](../gate.md).
