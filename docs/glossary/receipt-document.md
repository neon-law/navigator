---
title: Receipt Document
description: A Receipt Document holds expense evidence in the Costs Matter Folder.
---

A Receipt Document is a [Document](document.md) with kind `receipt`. Its [Matter Folder](matter-folder.md) is `Costs` by
default. Uploads default to internal visibility.

Code: `model::documents::ReceiptMetadata`.

The [Pointer](pointer.md) can carry `amount_cents`, `currency`, `payee`, and an [Expense Category](expense-category.md).
Include `transaction_id` or `journal_entry_id` when the source is known.

Supply the block with `navigator site document upload --kind receipt --receipt <yaml>`. For an email body, use
`navigator mail parse <reference> --body-as receipt --receipt <yaml>`. Re-upload the same bytes with an updated block to
change the receipt details on the operative revision and its pointer.

Review the receipt and any matching Mercury charges with its Document UUID and the date the charge occurred.

```bash
navigator project cost create --project <code> --receipt <document-uuid> --occurred-on YYYY-MM-DD
```

Use `--confirm --transaction-id <uuid>` to accept a suggested Mercury match. Use `--confirm` when the receipt supplies a
Cost Source Reference or the search finds no match. An unmatched cost appears under **Finances > Expenses**.

Review again when the charge appears and confirm the match to update the same cost. A Mercury import also confirms a
unique match between a posted card charge and an unmatched receipt. A recorded transaction returns the existing cost ID.
