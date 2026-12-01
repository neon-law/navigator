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

Vesta acceptsprivate estate-plan inquiries at `/private/estate-plan/start`. The operator sets
`NAVIGATOR_VESTA_PLAN_INVITATION` to a JSON object with an `audience` label, a positive integer `fee_dollars` and a
`password` in the deployment secret store. The invitation requires HTTP Basic authentication with the username `vesta`
for both the page and its intake form. Without a valid configuration, the route returns 404. A submitted inquiry enters
Vesta's lead intake for attorney follow-up.
