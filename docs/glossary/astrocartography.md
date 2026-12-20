---
title: Astrocartography
description: Astrocartography presents astrological angular lines over a geographic map for personal reflection.
---

Astrocartography presents astrological angular lines over a geographic map for personal reflection: the places where, at
one instant, each body rises (ASC), sets (DSC), culminates (MC), or reaches the lower meridian (IC). It is drawn from an
exact-time [Astrology Chart](astrology-chart.md), whose [Ephemeris](ephemeris.md) positions and settings supply the
inputs.

Code: `ephemeris::AstrocartographyGeometry`, `webapp::astrocartography::mercator`.

- Only an exact birth time yields lines; unknown and approximate clocks return none.
- The convention is geocentric and unrefracted, on a true horizon at zero altitude. Lines are WGS84 segments, numerical
  rows, and GeoJSON; Mercator display clipping is a separate step that leaves the canonical geometry unchanged.
- The result is request-local: it carries no birth input or location, and a map adapter receives only geographic
  segments and public body labels.
- The design gallery's reference map uses fixed inputs and gives no personal relocation advice.

The fixed Sun meridians are stored as [Astrocartography Reference Geometry](astrocartography-reference-geometry.md).
Solver bounds and the Mercator adapter are in [Astrocartography geometry](../ephemeris.md#astrocartography-geometry).
