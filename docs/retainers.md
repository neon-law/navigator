# Retainer terms

A Brand's standard retainer is a versioned record, a [Retainer Revision](glossary/retainer-revision.md). Every
engagement letter pins the exact revision it was generated from, and the signed copy records the revision the client
signed under. The model follows the [Clause library](clauses.md): a revision composes into the Template before it is
persisted, so the saved snapshot never resolves the library again.

## Publish a revision

Revisions live in the Firm Library at `retainers/library.yaml`, keyed `<brand>_<practice>_retainer@<n>`. Publishing a
revision is committing a new entry. Never edit an entry that an engagement may already pin; add the next number.

```yaml
sample_divorce_retainer@2:
  effective: 2026-06-01
  flat_fee_usd: 2500
  installments:
  - amount_usd: 1250
    due: on signing
  - amount_usd: 1250
    due: 30 days after signing
  scope: An uncontested dissolution.
  exclusions:
  - Trial.
  cost_pass_throughs:
  - Court filing fees.
  refund: Any unearned part of the fee is refunded if the engagement ends early.
  variants:
    negotiation:
      flat_fee_usd: 1
      installments:
      - amount_usd: 1
        due: on signing
      scope: A limited-scope fee negotiation.
  body: |
    The flat fee is {{flat_fee}}, payable:

    {{installments}}

    It covers {{scope}} It does not cover:

    {{exclusions}}

    You also pay these costs:

    {{cost_pass_throughs}}

    {{refund}}
```

The body is the rendered prose. Its fee placeholders are `{{flat_fee}}`, `{{installments}}`, `{{scope}}`,
`{{exclusions}}`, `{{cost_pass_throughs}}`, and `{{refund}}`; the body must state `{{flat_fee}}` and `{{refund}}`. The
installments must add up to the flat fee. Set `retired_at` to stop new references to a revision.

The library refuses a revision or variant that calls its flat fee nonrefundable without the disclosure California Rule
of Professional Conduct 1.5(e) requires: the client may discharge the lawyer at any time and may be entitled to a refund
of all or part of the fee. It always refuses an unconditionally nonrefundable flat fee.

## Pin a revision in an onboarding letter

```yaml
kind: onboarding
retainer: sample_divorce_retainer@2
```

Place `{{> retainer}}` in the body where the fee terms belong, and write no fee terms by hand. A named variant is
`retainer: {source: sample_divorce_retainer@2, variant: negotiation}`. A one-off departure is an override, recorded with
its reason in the snapshot's `retainer_source:` and composed as `<key>__override@<n>`:

```yaml
retainer:
  source: sample_divorce_retainer@2
  overrides:
    reason: Reduced fee agreed for a returning client.
    flat_fee_usd: 2000
    installments:
    - amount_usd: 2000
      due: on signing
```

An override must name its reason and the terms it changes, and passes the same fee and refund checks.

## The gate

For an unsigned onboarding draft, `navigator project gate` warns (N132) when:

- a newer revision of the pinned retainer is published, with its effective date; and
- the body writes fee terms by hand, a dollar amount or a fees heading, while the draft pins a retainer, or while the
  Firm Library publishes one the draft could pin.

An unknown or retired pin fails N132. Once the onboarding is executed, the draft draws no retainer warnings.

## Re-pin an unsigned draft

```bash
navigator notation retainer repin drafts/onboarding.md
```

The draft is rewritten to the current revision of its key. An executed engagement is refused: the signed copy is the
record.

## Record the signed revision

When DocuSign Connect files a completed engagement, both copies are filed with kind `onboarding`, never `unclassified`,
and carry `retainer: <key>@<n>` in their asset metadata. `navigator project sync` copies it to the signed pointer. A
Notation-sent envelope reads the revision from the Notation's Template snapshot. A reviewed PDF prepared with `navigator
project envelope prepare-pdf --onboarding <draft>` records the kind and revision on the Project's envelope row when it
is prepared; see [DocuSign](docusign-esignature.md).

## Report usage

```bash
navigator notation retainer list
```

Lists each revision with its effective date, flat fee, and status (current or retired), and the open Projects whose
engagement pins it. Publishing a later revision leaves every executed engagement listed under the revision it was signed
under.
