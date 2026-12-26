---
title: "Navigator Desktop"
description: "The Mac app for the Navigator Folder, and it opens on Chats."
---

Navigator Desktop is the Mac app for the [Navigator Folder](navigator-folder.md). Open it with `navigator desktop`. It
opens on **Chats**; **Files** shows each matter's documents and drafts, **Library** shows the files each [Firm](firm.md)
shares across matters, and **Sync** keeps the folder current. Sync lists each Project with the Navigator version its
repository pins, as its site last read it, or says that the version is unknown.

**Open in Zed** opens a Markdown file from Files or Library in the Zed editor. Refresh the pane to see saved edits. An
edited Firm file stops its repository from updating until the change lands there.

Chats give local demo replies. They read only the messages you type and last until you quit.

Library lists the synced [Firm Rules Repository](firm-rules-repository.md) and [Firm Library](firm-library.md): Drafts,
Clauses, skills, rules, and manifests. It reads the local copies, so it works offline, and it shows why a repository
could not update.

Code: `desktop::files::Workspace`, `desktop::Status`.

See [Local checkouts](../project-repositories.md#local-checkouts) to install it.
