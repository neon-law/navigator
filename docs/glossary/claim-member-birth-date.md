---
title: Claim Member Birth Date
description: The verified date of birth a Firm keeps encrypted to prepare a Legal Plan Claim.
---

A **Claim Member Birth Date** is the verified birth date of the client responsible for the claim. A lawyer working on
the [Project](project.md) saves the value in Navigator's signed-in browser form. The owning Firm and Person bind the
encrypted value. Navigator discloses its presence to the claiming workflow and decrypts it in memory to fill the
approved form. Each save uses the active KMS key version. An existing date remains readable while its wrapping key
version is enabled. Recording or replacing the date appends a [Claim Member Birth Date
Event](claim-member-birth-date-event.md).

Code: `store::claim_member_birth_date::save`.

The table is `claim_member_birth_date`.
