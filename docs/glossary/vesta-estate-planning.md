---
title: "Vesta Estate Planning"
description: "Vesta Estate Planning is the Guieb & Shook P.C. practice for wills, trusts, and tailored estate plans."
---

The Guieb & Shook P.C. practice for estate planning: wills, trusts, powers of attorney, and health-care directives
tailored to each person, with Nevada asset protection planning when it fits. It is a house [Brand](brand.md) with its
own hosts (`vestaestateplanning.com`), keyed `vesta` in [`views::brand::BrandKey`](../../views/src/brand.rs), and Neon
Law points to it from its own `/estate-planning` page.

A Vesta estate plan is where the client and the firm write the triggers that an optional [Death Check](death-check.md)
sets in motion: who to tell, which claims to file, such as a life insurance claim, and which accounts to close. The
check runs only while the client also holds an active [Same Day Legal](same-day-legal.md) subscription. Vesta's home
links to DeleteYourData.com, and DeleteYourData.com's home links back.

Vesta accepts private estate-plan inquiries at `/private/estate-plan/start` and, for current and former Apple employees,
at `/apple`. Both pages and their intake forms are always mounted and require HTTP Basic authentication with the
username `vesta`. The operator sets each password in the deployment secret store: `NAVIGATOR_VESTA_PLAN_PASSWORD` and
`NAVIGATOR_VESTA_APPLE_PLAN_PASSWORD`. Without a password, the page refuses every login. The Apple fee comes from
`NAVIGATOR_VESTA_APPLE_PLAN_FEE_DOLLARS`; without it, the page promises the fee in writing. The Apple rate applies once
the firm confirms current or past Apple employment on the client's LinkedIn profile. A submitted inquiry enters Vesta's
lead intake for attorney follow-up.
