---
title: "Document Index"
description: "The Document Index lists a Project's live documents and messages, each with a short summary."
---

One row for each live [Document](document.md) revision and [Communication](communication.md) on a Project: its version,
digest, kind, slug, visibility, date, source roles, page count, a summary of at most 300 characters, and key fields such
as parties, instrument numbers, dates signed, amounts, and addresses. A lawyer or an agent reads it before opening
files.

Code: `store::document_index::Entry`, `store::document_index::list`, `workflows_service::document_index::Reader`.

- The summary and key fields are a finding aid. Quote the document, never its row.
- A row is **stale** when its text has changed since it was read, or when the Firm has chosen another model.
- A client reads only client-visible rows. A summary drawn from an internal transcript stays hidden from the client.

Read it with `navigator project index`; see [Document index and semantic search](../document-index.md).

The table is `document_index`.
