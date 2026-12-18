---
name: certified-mail
description: >
  Send a letter, notice, or packet by USPS Certified Mail through the Firm's mail vendor, then file the receipts.
  Trigger whenever a document must go "by certified mail", "by mail", or "with return receipt", or when the lawyer asks
  to mail something, file mailing evidence, or obtain a mailer's signature on a proof of service. The Firm's vendor,
  address, and billing belong in its companion skill.
---

# Certified mail through the Firm's mail vendor

The Firm's mail vendor prints, mails, and scans the receipts back. Read the vendor's address and billing from the Firm's
companion skill; if the Firm has none, ask the lawyer. The service is USPS Certified Mail with Return Receipt, printed
single-sided, no staples.

## Steps

1. **Final mailing PDF.** Every required signature is present (DocuSign or a wet-signed scan) and the pages are
   read. Merge everything going in one envelope into a single PDF, in mailing order, named `YYYY.MM.DD_<name>.pdf`. If
   court instructions require an unsigned copy of the proof in the mailing, include it as directed and retain the
   original proof for the mailer to sign after deposit.
2. **Prepare the job sheet.** Use this local preview to check the signed packet and draft instructions.

   ```bash
   navigator mail packet --vendor <vendor-address> \
     --recipient "<Name>" --recipient "<Street or P.O. Box>" --recipient "<City, ST ZIP>" \
     --return-receipt --mail-by YYYY-MM-DD --dry-run <signed.pdf>
   ```

   Repeat `--recipient` for each address line. Prepare one unsent job draft per recipient in the Gmail MCP connector
   with the packet name, page count, and printing and mailing instructions. Ask for the certified receipt, tracking
   number, and return receipt. Use the [email draft skill](../email-draft/SKILL.md) for attachments. The lawyer reviews
   and sends the draft. Coordinate any same-day email service with the lawyer.
3. **File the mailing evidence.** Use the Gmail MCP connector for search, reads, attachments, labels, archive, and
   unsent drafts. Agents never send email. Follow the [triage email skill](../triage-email/SKILL.md) to save the raw
   message privately, file the local copy with Navigator, and archive it once the filing reads back. Upload the deposit
   receipt and any return receipt with `navigator site document upload --kind receipt`. Link the evidence of deposit,
   mailing receipt, and any delivery or unclaimed return to the same mailing in the private Project record. Record the
   article number and track delivery or return. Record the date the carrier reports for either outcome.

## Request the actual mailer's signature

Use DocuSign for every request to sign a declaration of mailing, certificate of service by mail, or corrected proof.
This applies to first-class and certified mail.

1. Verify the actual mailer, papers mailed, each recipient and address, and the USPS deposit date and place against
   the mailing record. If facts are missing or conflict, hold any affected envelope and use an unsent Gmail draft to ask
   for the missing fact or receipt. Keep the PDF out of the clarification draft and make no request to sign or return a
   scan.
2. Check the applicable court signature requirements. If the court requires another signature method, escalate to
   counsel before contacting the signer.
3. Prepare the reviewed proof PDF with the actual declarant's verified Person email as the signer.

   ```bash
   navigator project envelope prepare-pdf <project> <proof.pdf> \
     --sign <person-email>=<page>,<x>,<y> --field-spec <fields.yaml> --open
   ```

   For one coordinate signer, use `signer-1` in the field spec. Adjust these sample coordinates to the proof and add any
   required signer-completed fields.

   ```yaml
   fields:
     - role: signer-1
       kind: date_signed
       label: date_signed
       position: {page: 1, x: 290, y: 600}
   ```

   Use `--dry-run` to preview placements. Keep the envelope unsent while counsel reviews the PDF, recipient, signature,
   Date Signed, and any other fields. Counsel approves them before dispatch. Keep the verified deposit date in the proof
   and the actual signing date in the Date Signed field.
4. Follow [file, serve, and record](../efile-and-serve-sync/SKILL.md#file-a-signed-proof-of-service-by-mail) to verify
   completion, track acceptance, and record any authorized postage expense.

### Synthetic checks

- The mailing log and USPS receipt agree, and the court permits the signature method. Prepare an unsent envelope
  with the verified mailer, signature, and Date Signed fields.
- The mailer reports a deposit date different from the receipt. Draft a request to confirm the date and supply the
  deposit receipt. Leave the disputed envelope on hold and the clarification draft free of signature requests.

## Notes

- Mailing to a P.O. box is fine; certified mail waits at the counter, and the recipient may not pick it up. Count
  notice periods from the mailing date the receipt shows, not the delivery date, unless the governing rule says
  otherwise.
- Keep client names out of the email subject beyond what the job sheet prints.
