---
title: Firm Principal
description: >-
  One of a Firm's owners or managing members: the only people who set or change rates for the Firm's people.
---

A **Firm Principal** is one of a [Firm's](firm.md) owners or managing members. Only a principal sets or changes a
firm-wide [Attorney Rate](attorney-rate.md) for the Firm's people, their own rate included, and only a principal may
type a rate on a single [Time Entry](time-entry.md) (Waleed, 2026-12-05). Everyone else on the Firm reads the rates on
`/app/portal/rates` but sees no form; an entry they save takes the resolved rate.

Code: `store::firm_principals::set_principal`, `store::firm_principals::may_set_rate`.

It is `person_firm_role.is_principal`, a per-Firm designation on the membership, not a deployment tier and not a list of
names, so each Firm using Navigator controls its own rates. A deployment Owner or Admin who is not a principal of a Firm
sets no rate there. When principals were introduced (2026-12-06), every admin member of a Firm became one; a Firm
created since starts with its Admin DRI (`store::firms::create`). A principal names or removes the others from the Rates
page, a principal must be a member of the Firm, and the Firm always keeps at least one
(`store::firm_principals::set_principal` locks the Firm row so two removals cannot leave it with none).

A principal sets rates for the Firm's members and for anyone on the firm side of the Firm's matters, such as contract
counsel, never for a client or the other side (`store::firm_principals::rate_people`). On one matter, its Lawyer
[DRI](directly-responsible-individual-dri.md) also sets the rates of that matter's lawyers and clerks, and nowhere else.
The same check (`store::firm_principals::may_set_rate`) guards the Rates page, the matter's Fee structure, `POST
/app/api/attorney-rates`, and a rate typed on a proposed entry.

- Vocabulary: [`store::firm_principals`](../../store/src/firm_principals.rs)

The column is `person_firm_role.is_principal`.
