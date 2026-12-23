---
title: "Document Passage"
description: "A Document Passage is a stretch of a document's text that a search finds by words or meaning."
---

A stretch of at most 1,200 characters from a document, its transcript, or a [Communication](communication.md), with its
page and character offsets. When the Firm has chosen an embedding model, the passage also holds a vector with the model,
version, and dimensions that made it. Passages belong to a [Document Index](document-index.md) row and leave with it.

Code: `store::document_index::Passage`, `store::document_index::search`, `document_text::passages::cut`.

Search them with `navigator project search --semantic`; see [Search by meaning](../document-index.md#search-by-meaning).

The table is `document_passage`.
