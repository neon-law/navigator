---
title: "Firm Shared Folder"
description: "The Google shared drive a Firm names to hold its Project repositories on each lawyer's Mac."
---

Each Firm has its own Firm Shared Folder. An Owner names it on the Firm edit page, using the shared drive's name as
Google Drive shows it. On a Mac, `navigator sync` and `navigator project watch` look for that drive in Google Drive for
desktop and keep one repository per Project of that Firm in it. A person who works with several Firms gets each Firm's
Projects in that Firm's folder. When a drive is missing, both commands name it on that Firm's Projects and sync the
others.

`--dir` and `NAVIGATOR_WORKSPACE_ROOT` take precedence and hold every Project. A Firm that names no folder, and every
other operating system, uses `~/Navigator` . Everyone with access to the shared drive can read the repositories in it,
so its membership follows the Firm's own access rules.
