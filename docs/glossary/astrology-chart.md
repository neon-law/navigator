---
title: Astrology Chart
description: An Astrology Chart presents celestial longitudes on a zodiac wheel with a text alternative.
---

An Astrology Chart presents celestial longitudes on a zodiac wheel, with a text alternative listing each position.
[Astrology and Tarot](astrology-and-tarot.md) uses it for personal reflection. An [Ephemeris](ephemeris.md) supplies the
positions; the chart's settings say how they are interpreted. A Person's saved [Birth Details](birth-details.md) or
one-time inputs with a [Birth Time](birth-time.md) feed it.

Code: `ephemeris::AstrologyChartProvider`, `portal::private_chart::calculate`, `webapp::astrology_chart`,
`webapp::personal_chart`.

- A signed-in Person calculates their own chart at `/me` from saved details or at `/app/chart` from one-time inputs
  (`POST /app/api/astrology-chart`). A Project's `astrology_chart` Matter Page Section calls `POST
  /app/api/projects/{id}/astrology-chart`, open to a participating Client or lawyer-tier viewer, never to Clerks or
  unrelated viewers.
- Every calculation needs explicit consent for the `personal_reflection` purpose. Scoped machine sessions (CI included)
  and read-only client viewing sessions cannot calculate; cookie requests need CSRF protection.
- Birth inputs and results stay in the request and its `private, no-store` response. No saved chart, chart history,
  shared cache entry, browser storage, or analytics receives them.
- An unknown birth time gives no positions; an approximate one gives no houses or angles.

Endpoints, form behavior, and conventions are in [Chart surfaces](../ephemeris.md#chart-surfaces).
