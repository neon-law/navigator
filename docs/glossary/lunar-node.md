---
title: Lunar Node
description: A Lunar Node is where the Moon's orbit crosses the ecliptic, ascending at the North Node.
---

## Lunar Node

A Lunar Node is a point where the Moon's orbit crosses the ecliptic. The North Node is the ascending crossing and the
South Node is the descending crossing, exactly opposite it. An [Astrology Chart](astrology-chart.md) names which
convention each node uses:

- The **mean** node follows the IERS 2003 mean longitude of the ascending node, a smooth average.
- The **true** node is the ascending node of the Moon's osculating geocentric orbit, read from the
  [Ephemeris](ephemeris.md) Moon and Earth positions. It oscillates around the mean node by up to about 1.7 degrees.

Both are reported on the true ecliptic and equinox of date with zero latitude. The chart bodies are `mean_node`,
`mean_south_node`, `true_node`, and `true_south_node`; a chart lists each by its full name, such as True North Node.
