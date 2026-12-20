---
title: Birth Details
description: Birth Details are the date, local time, city, and country a Person saves for an Astrology Chart.
---

## Birth Details

Code: `store::person_birth_details::BirthDetails`, `store::person_birth_details::save`.

Birth Details are the four fields a signed-in [Person](person.md) can save, edit, and remove on their own Vesta profile.
The [Astrology Chart](astrology-chart.md) resolves the place and civil clock when the Person requests a calculation. A
Person removes the details from their profile, and deleting the Person removes the row. When duplicate Persons merge,
the kept Person’s details take precedence if both have saved details.

The table is `person_birth_details`.

Schema [`person_birth_details`](../../store/postgres/schema.sql).
