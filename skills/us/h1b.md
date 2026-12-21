---
jurisdiction: US
practice_area: h1b
name: H-1B Specialty Occupation Playbook
version: "1"
notations:
  - onboarding__letter
  - us__h1b_registration
  - us__h1b_petition
---

# H-1B Specialty Occupation Playbook

This playbook runs an employer-sponsored H-1B engagement: the cap registration, the Labor Condition Application, and the
Form I-129 petition. It carries no real matter, client, or production identifier — see
`docs/public-contributor-safety.md`. The rules below were checked against USCIS, Department of Labor, and Federal
Register sources in December 2026. Re-check every fee and date against the linked source before quoting it to a client.

## Scope

The client is the employer (the petitioner). The employee (the beneficiary) is a party to the petition, so the
engagement letter states whom the firm represents and how it shares information between them. One Project holds one
employee's case.

Pin this skill with:

```bash
navigator project skill use us h1b
```

Pinning bundles three Notations:

| Notation | Use it when |
| --- | --- |
| `onboarding__letter` | Every matter. It opens the engagement with the employer. |
| `us__h1b_registration` | The employee is new to H-1B and subject to the annual cap. |
| `us__h1b_petition` | A selected registration, or a cap-exempt, change-of-employer, extension, or amendment case. |

## Choose the path

1. **New employment, subject to the cap.** Register in March, then petition after selection. Use both Notations.
2. **Cap-exempt employer** (an institution of higher education, its related nonprofit, a nonprofit or government
   research organization). Petition at any time. Skip the registration.
3. **Change of employer.** The employee already counted against the cap. Petition at any time. The employee may start
   once the petition is properly filed, if the employee has not worked without authorization.
4. **Extension or amendment** with the same employer. Petition before the current stay expires. H-1B time is capped at
   six years total, with longer extensions only through a pending or approved green-card process.

## Registration (`us__h1b_registration`)

1. Confirm the job is a specialty occupation: it requires a bachelor's degree or higher in a field directly related to
   the duties. A general degree does not qualify.
2. Confirm the offered wage. Selection is weighted by the OEWS wage level the wage meets: a Level IV wage is entered
   four times, Level I once. Record the level the attorney relied on.
3. The employer registers through its USCIS organizational account. The fee is $215 per registration.
4. USCIS opens registration once a year, usually in March, and announces the dates shortly before. Record the window as
   a Deadline as soon as USCIS announces it.
5. When USCIS posts the result, fire `selected` or `not_selected`. A selected registration opens the petition Notation.

Source: the USCIS H-1B cap season page,
<https://www.uscis.gov/working-in-the-united-states/temporary-workers/h-1b-specialty-occupations/h-1b-cap-season>.

## Labor Condition Application

1. File Form ETA-9035E through the Department of Labor's FLAG system for each worksite. DOL certifies or returns it
   within 7 working days.
2. Prevailing wage levels change for LCAs filed on or after February 9, 2027. Check which rule applies on the filing
   date.
3. Notice: post at the worksite in two or more conspicuous places for 10 days, or give it electronically, on or within
   30 days before filing the LCA.
4. Public access file: complete it within one working day after filing. It holds the certified LCA, the wage
   documentation, the prevailing wage source, proof of notice, and the benefits summary.
5. File the certified LCA into the matter at `document_intake__certified_lca`.

Sources: 20 CFR 655.730–655.760 and the [prevailing wage final
rule](https://www.govinfo.gov/content/pkg/FR-2026-12-11/html/2026-25225.htm).

## Petition (`us__h1b_petition`)

1. Use the current Form I-129 edition shown at [uscis.gov/i-129](https://www.uscis.gov/i-129). Every page must come from
   that edition.
2. A cap petition is filed on or after April 1, within the 90-day window on the selection notice, and no more than six
   months before the start date.
3. Compute the fees from the intake answers: the base fee, the Asylum Program Fee (by employer size and nonprofit
   status), the ACWIA training fee (by headcount), the $500 fraud fee on initial and change-of-employer petitions, and
   the Public Law 114-113 fee for employers with 50 or more U.S. employees, more than half in H-1B or L-1 status. That
   last fee also applies to extensions filed on or after September 9, 2026. Confirm each amount on [Form
   G-1055](https://www.uscis.gov/g-1055) the week of filing.
4. **Employee outside the United States.** A presidential proclamation requires a $100,000 payment through pay.gov
   before filing a new petition for a worker outside the United States without a valid H-1B visa. In-country changes of
   status, extensions, and amendments that are granted are exempt. The proclamation was extended to September 21, 2027,
   and its enforcement has been in litigation. Check the [USCIS H-1B
   page](https://www.uscis.gov/working-in-the-united-states/h-1b-specialty-occupations) on the filing date.
5. A DHS proposed rule would add a large fee to every cap-subject petition. It is not final. Check its status before
   quoting cap fees.
6. Premium processing (Form I-907) costs $2,965 and gets action within 15 business days.
7. Record the receipt notice, then the decision. A Request for Evidence returns the matter to
   `lawyer_review__rfe_response` before the response is filed. File the approval notice into the matter at
   `document_intake__approval_notice`.

## Students on OPT

A timely cap petition that requests a change of status extends an F-1 student's status and work permission to April 1 of
the fiscal year (cap-gap). Ask for the updated Form I-20 and file it into the matter.

## Out of scope

This playbook does not cover PERM labor certification, immigrant petitions, consular processing, or other work visas.
Open a separate Project Skill for each rather than extending this one.
