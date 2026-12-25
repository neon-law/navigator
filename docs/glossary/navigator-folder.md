---
title: "Navigator Folder"
description: "The Navigator Folder is ~/Navigator, the one folder on your computer that holds your matters."
---

The Navigator Folder is `~/Navigator`. Each matter you work on is a [Project](project.md) folder inside it, at
`~/Navigator/<code>`.

Start every coding or lawyering session with an agent here. From this one folder, an agent can work with:

- your matters, side by side;
- your [Firm](firm.md)'s [templates](firm-library.md) and [skills](firm-skill.md);
- your Deadlines, Tasks, and the [Conflict-Check Graph](conflict-check-graph.md), through the
  [Navigator MCP](navigator-mcp.md) and the `navigator` command.

Run `navigator sync` to fill the folder and keep it current. On a Mac, [Navigator Desktop](navigator-desktop.md) shows
the same folder.

Code: `cli::projects::workspace_root::root`.

See [Local checkouts](../project-repositories.md#local-checkouts) for how sync works.
