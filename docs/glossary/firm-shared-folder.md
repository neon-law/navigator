---
title: "Firm Shared Folder"
description: "The Google shared drive a Firm names to hold its Project repositories on each lawyer's Mac."
---

An Owner names the Firm Shared Folder on the Firm edit page, using the shared drive's name as Google Drive shows it. On
a Mac, `navigator sync` and `navigator project watch` look for that drive in Google Drive for desktop and keep one
repository per Project in it. When the drive is missing, both commands stop and name it.

`--dir` and `NAVIGATOR_WORKSPACE_ROOT` take precedence. A Firm that names no folder, and every other operating system,
uses `~/Navigator` . Everyone with access to the shared drive can read the repositories in it, so its membership follows
the Firm's own access rules.
