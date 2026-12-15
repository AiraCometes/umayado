#!/usr/bin/env python3
"""Runs the timeline model against mutations that break what it claims.

Each fault is a change to `timeline.qnt` that a regression in
`src/timeline.rs` could make too, together with the invariant that has to
report it.

    python verification/quint/faults.py [--check-anchors] [--max-steps N]

See `mutations.py` for the flags, the exit codes and the reporting.
"""

from __future__ import annotations

from mutations import Fault, main

FAULTS: list[Fault] = [
    Fault(
        "a stretch of losses is counted once",
        "reportIsOneStretch",
        "count' = if (lost) count else count + 1",
        "count' = count + 1",
    ),
    Fault(
        "a packet ends the stretch it arrived during",
        "lostIsReported",
        "      clock' = pts + len,\n"
        "      base' = if (base == -1) (if (clock == -1 and lost) ORIGIN else pts) else base,\n"
        "      lost' = false,\n",
        "      clock' = pts + len,\n"
        "      base' = if (base == -1) (if (clock == -1 and lost) ORIGIN else pts) else base,\n"
        "      lost' = true,\n",
    ),
    Fault(
        "a hole is paid exactly once",
        "clockAccounts",
        "owed' = if (pays) owed + hole else owed,",
        "owed' = if (pays) owed + 2 * hole else owed,",
        2,
    ),
    Fault(
        "a hole that is paid is reported as damage",
        "silenceIsReported",
        "val reports = (pays or corrupt) and not(lost)",
        "val reports = corrupt and not(lost)",
        2,
    ),
    Fault(
        "a lost first packet is measured from where the audio starts",
        "clockAccounts",
        "if (clock == -1 and lost) ORIGIN else clock",
        "clock",
    ),
]


if __name__ == "__main__":
    raise SystemExit(main(FAULTS, "timeline.qnt", __doc__ or "", 4))
