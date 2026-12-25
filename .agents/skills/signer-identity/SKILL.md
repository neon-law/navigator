---
name: signer-identity
description: >
  Keep a client's Navigator Person email, the DocuSign signer, and the engagement letter's recipient the same personal
  address. Trigger before sending or registering any DocuSign envelope, when `navigator project envelope register`
  returns 422, when opening a matter, or when a Person still carries a placeholder email. Covers the rule, the pre-send
  check, and the manual parity check until a sync job exists.
---

# One person, one personal email, everywhere

**The client's personal email is the identity.** The Navigator Person, the DocuSign signer, and the Gmail thread must
all use the same address the client gave us. Never leave a placeholder (a plus-address on a Firm domain, `example.com`)
on a Person who will sign.

## At intake

1. Ask the client for the personal email they will sign from. Record it on the Person when the matter opens.
2. Replace a placeholder before opening signature review. Onboarding refuses client plus-addresses on the Firm's
   approved email domain or its Brands' email domains. Live accounts also refuse reserved example and test domains.
3. Have an Admin verify the correct address from the client's original correspondence, then run `navigator site person
   set-email <person-id> --email <address> --attest`. Navigator records the Admin's attestation when the primary address
   changes. Verify the primary address on the same Person before reopening signature review.

## Before sending or registering an envelope

1. Read the Person's email on the Project (participants, then the Person row).
2. Read the envelope's signers with `navigator project envelope read <envelope-id-or-link> --host <host>`. A
   `client_not_signer` reason means the Project's client is not among them.
3. The provider must record the client's primary signing address and the signing lawyer when the Draft has a Firm
   signer. Correct a wrong Person address or have the lawyer review the provider recipients, then send or run
   `navigator project envelope register <envelope-id> --project <code> --draft <draft> --host <host>`.
4. An `envelope_signer_mismatch` response names the roles to verify. Use the read command to compare the provider's
   signer evidence with the authorized Person record. Report workflow failures to Navigator by mechanism, with no names,
   codes, or emails.

## Parity check until the sync job ships

Compare each open Project's client email against the signers of its sent or completed envelopes and list every mismatch.
Report the list to the lawyer. Never change DocuSign contacts or resend an envelope on your own.

## Rules that still apply

* Use the Gmail MCP connector for Gmail mailbox access. Agents leave email as unsent drafts. DocuSign sends are the
  lawyer's.
* The browser tool may be denied on `docusign.com`, and the lawyer signs in. Never enter a password.
* An issue tracker carries no PII: say "the client's personal email", never the address.
