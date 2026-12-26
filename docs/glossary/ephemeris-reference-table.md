---
title: Ephemeris Reference Table
description: An Ephemeris Reference Table contains exact daily celestial samples without personal chart inputs.
---

An Ephemeris Reference Table holds reusable celestial positions at universal civil midnight, one row per date and body,
with explicit time, frame, source, and numerical conventions. It contains no person, [Project](project.md), matter,
birth location, timezone, consent, chart request, house calculation, or cache record. It is calculated from the same
pinned DE440 source as the [Ephemeris](ephemeris.md), whose raw-source manifest stays a separate contract.

Code: `ephemeris::EphemerisReferenceTable`, `ephemeris::EphemerisReferenceRow`, `scorpio::ephemeris_tables::publish`.

- Coverage is `[1900-01-01, 2050-01-01)`, in batches of 1 through 366 days. Dates before 1972 use UT1, later dates UTC;
  every sample is evaluated exactly, never interpolated.
- Bodies are the Sun through Pluto and the mean lunar node; Chiron, minor bodies, and fixed stars are outside it.
- Row schema, numerical algorithm, and raw-source manifest versions are distinct; samples from different conventions
  are never silently combined. Validation margins are software cross-checks, not astronomical error bounds.
- `scorpio tables` (Owner or Admin only) writes an immutable local Parquet/CSV bundle, optionally with an Iceberg v2
  layout or a DuckDB file; `scorpio promote` selects a validated bundle.

The row dictionary, file layouts, identities, and commands are in [Ephemeris reference
tables](../ephemeris.md#reference-tables).
