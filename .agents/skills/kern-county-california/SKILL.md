---
name: kern-county-california
description: >
  Look up a case, hearing date, department, and Family Court Services (FCS) date in the Superior Court of California,
  County of Kern (Bakersfield): the public docket portal, the account-gated Court Portal, the clerk's no-phone-lookup
  rule, and recording what is found in Navigator. Use whenever a Kern County matter needs a verified hearing time,
  department, or docket. Filing is `kern-county-ca-efiling`.
metadata:
  jurisdiction: CA
  jurisdiction-code: "06029"
  county: Kern
  court: "Superior Court of California, County of Kern"
---

# Kern County, California

Checked 2026-11-29 against the court's public pages. Items marked UNVERIFIED were not confirmed on a live screen; follow
the screen and update this skill. Shared steps: `california-court-records`.

**Hard rules.** The agent never solves a CAPTCHA or bot check, never registers an account, never signs in, and never
enters a password. It opens the page, fills the search fields, and hands the tab to the lawyer. A record search is
read-only. Results name real people: they go in the matter repository only, never in Linear, a commit message, or
another matter.

## 1. Order of attack

1. **Public docket (Register of Actions):** `https://odyprodportal.kern.courts.ca.gov/portalprod`, linked from the
   court's Court Records page. Search by case number. Read the next hearing date, time, department, and the docket
   entries. Needs no account. UNVERIFIED: the page may not finish loading in an automated browser; the lawyer then opens
   it in their own browser.
2. **Court Portal:** `https://portal.kern.courts.ca.gov/`. Case data search needs a registered account; the public is
   limited to 50 cases per hour. It sits behind Cloudflare. The agent stops at the Register/Login screen; the lawyer
   registers or signs in. For non-criminal cases filed before 2025-09-25, drop the hyphens from the case number
   (`BFL-21-000000` becomes `BFL21000000`; UNVERIFIED).
3. **Client's court notice** (a notice of hearing, an FCS notice), if the client has one.
4. **Clerk, in writing or in person.** The court states that case information is not given by telephone and that
   case-number lookups are not taken by phone. Email the Family Law division from the court's Family Law page (draft
   only; the lawyer sends), or visit the clerk at the Metro Justice Building. Do not plan on a phone call.

The Judicial Council's e-filing report lists Journal Technologies as Kern's case system. When the court's own pages and
that report disagree, follow the court.

## 2. Family Court Services

Read the FCS page for its phone, fax, room, and hours, and have the case number ready. Child custody mediation is
confidential and attorneys are not permitted at it. A remote appearance is arranged by phone at least one business day
ahead. Use the Family Law and Self-Help pages for directions and logistics, not case status.

## 3. Reading the case number

`BFL` is the Bakersfield family law case type; the next two digits are the filing year; the last six are the sequence.

## 4. Record what is found

- Update the matching Navigator Deadline: replace the `UNVERIFIED:` title and placeholder time with the verified time in
  Pacific time, the department, and the authority (docket or notice, with the date read).
- Add the FCS date as its own Deadline if one exists.
- Complete the Task to confirm the hearing; cancel any clerk-inquiry Task the lookup overtook.
- File a screenshot or notice with `navigator site document upload`, never in Git.
- Move the shared-calendar event to the verified time.
