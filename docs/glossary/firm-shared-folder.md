---
title: "Firm Shared Folder"
description: "The Google shared drive a Firm names to hold its Project repositories on each lawyer's Mac."
---

Each Firm has its own Firm Shared Folder. An Owner names it on the Firm edit page, using the shared drive's name as
Google Drive shows it. `navigator sync` and `navigator project watch` look for that drive in Google Drive for desktop,
in the account whose email `navigator site whoami` reports for the host, and keep one repository per Project of that
Firm in it. A person who works with several Firms gets each Firm's Projects in that Firm's folder. When a drive is
missing, both commands name it on that Firm's Projects and sync the others.

A Firm that names no folder uses the person's own shared drive, named after their sign-in email in the same account:
`~/Library/CloudStorage/GoogleDrive-<sign-in email>/Shared drives/<sign-in email>` . `--dir` and
`NAVIGATOR_WORKSPACE_ROOT` take precedence and hold every Project. A computer without Google Drive for desktop needs one
of them.

A person's own drive has two members: that person, who syncs to it from one Mac, and a Firm administrator, who does not
sync or edit there. Google Drive cannot merge two writers' Jujutsu and Git metadata. Navigator does not set Drive
membership. In the drive's settings, turn off access for people outside the drive and outside the organization. Everyone
with access to a shared drive can read the repositories in it, so its membership follows the Firm's own access rules.
