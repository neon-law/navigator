---
title: "Gate"
description: "The project gate checks a repository's Markdown, YAML, and seed documents against Navigator's rules."
---

`navigator project gate`, the command that checks one recognised repository — its authored Markdown, YAML, and seed
documents — against the Neon Law Navigator rule set, the same engine `navigator-lsp` runs on every keystroke. It takes
no path: it identifies the repository root by the `README` and `.git` beside it and refuses to run anywhere else. In a
Project repository it skips the Git-ignored document bytes under the root `documents/` directory, and validates each
committed [Pointer](pointer.md) under `blobs/` in a separate pass. Safe-by-construction fixes land as it goes; errors
fail the run and warnings print but pass. `--ci` writes no repository content, holds the origin pass to a built tree, on
a pull request refuses a [closing trailer](closing-trailer.md) the body says is premature, and on a push to `main`
checks the manifest against the live row.

The top-level `version:` in a Project's `navigator.yaml` selects its exact gate release. An installed CLI from another
release or a development build runs the pinned executable before applying any content rule or fix, forwarding flags,
output, and exit status. It verifies and caches a missing release. A failed download or version check stops the run.
`navigator validate` uses the installed CLI's rules.

In a Project repository the gate is the required check. Each repository carries two Forgejo Actions workflows, generated
byte-exact by `navigator project scaffold` and restored by `navigator project repository sync-skills`:
`.forgejo/workflows/gate.yml` runs `navigator project gate --ci` on every pull request and posts the required context
`gate / gate (pull_request)`, and `.forgejo/workflows/cd.yml` runs the live document check, the seed import and the
main-push notice on every merge to `main`. Both install the release `navigator.yaml` pins. The gate refuses a tracked
`.github/workflows/` directory in a Project repository.

`navigator validate [DIR]` is the same rule set aimed at an arbitrary directory. It defaults to `.`, takes `--fix`,
`--errors-only`, and `--ci`, and makes no assumption about the surrounding repository.

- Reference: [`gate`](../gate.md)
