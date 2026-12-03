+++
id = "01a23a8e-126c-7730-b7ef-8d37bf515f00"
number = 10
title = "ADR 0001: corridor’s KPIs"
status = "approved"
tasks = ["COR-11"]
author = "claude:3d78b292"
reviewers = []
created = 2026-12-03T06:18:39Z
updated = 2026-12-03T06:27:17Z
+++

The first ADR: what corridor measures, and what counts as good, before COR-13 writes the benchmarks.

To settle:
1. **The principle:** absolute numbers on `Local`, and ratios against bare `ssh` over `SystemSsh`, so the KPIs measure corridor's own cost rather than the network's.
2. **The 11 KPIs and their targets.** None is measured yet. They come from the design's limits and from what a pipe and JSON allow. The rule for resetting them: one more than 4× from the first measurement is set again at 2× that number.
3. **What CI gates on:** only the results that don't depend on the runner's speed. Those are the ratios (KPIs 2 and 5, and the `SystemSsh` ratios) and the counted heap (KPIs 7 and 8). Everything else is recorded as an artifact and compared by hand before a release.
4. **p99s:** criterion doesn't report them, so the latency KPIs need a sampling loop of their own. That bears on COR-13's choice of dependency.
5. **Left out on purpose:** hung-bridge detection (the design's 30 s + 30 s, already tested on a paused clock) and the backoff's random wait (subtracted from KPI 9).
