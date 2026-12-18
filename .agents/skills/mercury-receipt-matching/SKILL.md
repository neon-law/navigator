---
name: mercury-receipt-matching
description: >-
  Match a saved receipt to a Mercury card charge, verify its attachment, and record the settled Project Cost. Use for a
  Mercury receipt or card charge that needs matching or filing.
---

# Match a Mercury receipt

## File the source

Identify the owning Firm and Project before using the receipt. If the source arrived by Gmail, read and download it
through the Gmail MCP connector. Leave every composed email as an unsent draft for the lawyer.

Preserve the original in the Project as an internal Receipt Document. Use the saved file and a private receipt YAML
block with the verified amount in cents, currency, payee, and expense category. Record the returned Document UUID. For a
Gmail receipt, archive the message once the Document reads back, as the `message-processing` skill's **Archive the
message** section describes.

```bash
navigator site document upload --project "$project" --host "$host" \
  --file "$original" --kind receipt --visibility internal --receipt "$receipt_yaml"
```

Keep the file, transaction and attachment identifiers, and readback evidence in approved private stores.

## Find the exact card charge

Use the [official Mercury CLI](https://github.com/MercuryTechnologies/mercury-cli) with the approved session for the
owning Firm. Check local help for the installed version. Start with the merchant and a date range that covers the
purchase in the receipt's time zone. Include pending charges when the receipt predates settlement.

```bash
mercury --format json transactions list --search "$merchant" --start "$start" --end "$end"
```

If merchant search misses, repeat without `--search` and compare the returned amounts to the exact receipt amount in the
ledger currency. Keep the debit direction and the card-charge type in the match. Use `--account-id` or `--card-id` only
when the receipt or the lawyer confirms it. Read every relevant page. Purchase and posted dates may differ. Use
`--start` and `--end` for the creation date and `--posted-start` and `--posted-end` for the posted date. Mercury
documents the [transaction filters](https://docs.mercury.com/reference/listtransactions).

Check the merchant, amount, currency, date, and any account or card evidence. Ask the lawyer to identify the charge when
two candidates still fit, or to explain a discrepancy such as foreign exchange. Wait for confirmation before uploading.
Keep an unmatched Receipt Document available for follow-up.

## Attach once and verify

Read the chosen transaction again, including its attachments.

```bash
mercury --format json transactions get --transaction-id "$transaction"
```

Use a private copy of the receipt with a stable basename for this Document, for example `receipt-<document-uuid>.pdf`,
retaining its extension and exact bytes. If the same receipt is already attached, reuse it. Compare the recorded
attachment readback or the receipt bytes when a name alone leaves doubt. Stop for review if an existing attachment
cannot be identified. With authorization and one confirmed charge, attach the file directly.

```bash
mercury --format json transactions attachments attach --transaction-id "$transaction" \
  --file "$receipt_copy" --attachment-type receipt
```

Read the transaction again. Verify the expected file appears once as a receipt on that exact transaction. Record the
attachment ID or verified readback privately. After a lost response, check readback before considering a retry. When
readback is unavailable or inconclusive, stop and report the unresolved upload. Mercury documents the [attachment
endpoint](https://docs.mercury.com/reference/uploadtransactionattachment).

## Record the settled cost

Receipt attachment can succeed on a pending card charge. Wait for the reviewed charge to settle before posting a
confirmed Project Cost. Confirm the final amount and the same transaction against the saved Receipt Document.

```bash
navigator project cost create --host "$host" --project "$project" \
  --receipt "$receipt_document" --occurred-on "$charge_date"
navigator project cost create --host "$host" --project "$project" \
  --receipt "$receipt_document" --occurred-on "$charge_date" --confirm --transaction-id "$transaction"
```

Run the second command only after the lawyer confirms the reviewed charge. Read the result in the Project's **Finances >
Expenses**. A repeated posting for the same Cost Source Reference returns the existing cost.
