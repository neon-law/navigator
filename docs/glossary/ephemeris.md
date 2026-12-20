---
title: Ephemeris
description: An Ephemeris provides celestial positions for specified times under explicit calculation settings.
---

An Ephemeris provides celestial positions for specified times under explicit calculation settings. Navigator computes
positions itself from pinned NASA/JPL kernels (DE440, plus a Horizons SPK for Chiron) rather than calling an external
provider. Each calculated [Astrology Chart](astrology-chart.md) or [Astrocartography](astrocartography.md) map records
its provider, version, time standard, coordinate frame, and settings, so the result can be reproduced from the pinned
kernel bytes. An [Ephemeris Reference Table](ephemeris-reference-table.md) is the non-personal daily-row product of the
same sources.

Code: `ephemeris::Ephemeris`, `ephemeris::load`, `ephemeris::AstrologyChartProvider`,
`scorpio::ephemeris_download::run`.

- `ephemeris/manifest.json` pins each kernel's SHA-256 and byte size; loading refuses any mismatch, and chart requests
  answer 503 until every kernel has verified. Kernels stay outside the repository and never in the public assets bucket.
- The frame is ICRF/J2000; segments in any other frame are refused, not rotated. Civil times before 1972 are UT1; from
  1972 they are UTC with pinned leap seconds.
- Personal birth inputs stay request-local: calculation makes no network calls and creates no persistent record.
- Downloading raw sources (`scorpio download`) requires an Owner or Admin session; cached roles grant no access.

Sources, verification margins, the supported conventions, and the CLI are in [Ephemeris](../ephemeris.md).
