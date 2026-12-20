---
title: Project Code Rename
description: A Project Code Rename changes a Project's code and records the DevOps follow-up for the old spelling.
---

A **Project Code Rename** changes one [Project](project.md)'s `code` and keeps the list of coordinates that still use
the previous spelling. The code is unique within the owning [Firm](firm.md). It is also unique across Firms, because
`/app/projects/{code}` addresses one Project. `project_code_available` is the check matter-open and rename both run.

Code: `store::project_code_rename::ProjectCodeRename`, `store::project_code_rename::rename_project_code`.

The rename is one transaction. It writes the new code and this row together. The row's `follow_ups` name the Forgejo
repository (`<firm-slug>/<code>`), the [Project Folder](project-folder.md) names (the working root, and Client
Submissions), the documents prefix `projects/<code>/documents`, the finance prefix `finance/<code>`, and
`repository_url` when its last path segment is the old code. One Project has at most one unfinished rename.

`navigator project rename` and `POST /app/api/projects/{id}/code` record the row. An Owner, or an Admin who oversees the
owning Firm, may rename. `hudson ops forgejo apply-project-code-rename` renames the Forgejo repository and writes the
recorded repository URL. The operator marks each remaining follow-up complete after moving that coordinate.
`completed_at` is set when every follow-up is done. A direct update of `project.code` stays refused.

The table is `project_code_rename`.
