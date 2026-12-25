#!/usr/bin/env python3
"""Name each uncovered line in the required coverage scope.

Usage: missed-lines.py EXPORT EXCLUSIONS ROOT, where EXPORT is the output of
`cargo llvm-cov report --json`.

A generic or inlined function is compiled into several binaries. The coverage
total credits its best-covered copy, so one copy must run every line. This
prints the lines the best copy missed.
"""
import collections
import json
import sys


def line_counts(regions):
    """Each line's count: the highest region that starts there, else the one it continues."""
    code = [r for r in regions if r[5] == 0 and r[7] == 0]
    points = sorted({(r[0], r[1]) for r in code} | {(r[2], r[3]) for r in code})
    by_line = collections.defaultdict(list)
    for point in points:
        around = [r for r in code if (r[0], r[1]) <= point < (r[2], r[3])]
        inner = max(around, key=lambda r: (r[0], r[1], -r[2], -r[3]), default=None)
        by_line[point[0]].append((inner and inner[4], inner and (inner[0], inner[1]) == point))
    counts, carried = {}, None
    for line in range(points[0][0], points[-1][0] + 1) if points else ():
        starts = [count for count, begins in by_line[line] if begins]
        if starts or carried is not None:
            counts[line] = max([carried or 0, *starts])
        if by_line[line]:
            carried = by_line[line][-1][0]
    return counts


def main(export, exclusions, root):
    with open(exclusions, encoding="utf-8") as listed:
        skipped = {line.strip() for line in listed}
    with open(export, encoding="utf-8") as report:
        data = json.load(report)["data"][0]
    short = {f["filename"]: f["filename"].removeprefix(root) for f in data["files"]}
    copies = collections.defaultdict(list)
    for function in data["functions"]:
        name = short.get(function["filenames"][0])
        if name and name not in skipped:
            first = function["regions"][0]
            copies[name, first[0], first[1]].append(line_counts(function["regions"]))
    for (name, _, _), counted in sorted(copies.items()):
        best = max(counted, key=lambda lines: sum(map(bool, lines.values())))
        for line, count in best.items():
            if not count:
                print(f"{name}:{line}")


main(*sys.argv[1:])
