#!/usr/bin/env python3
"""Runs the timeline model against mutations that break what it claims.

Each fault is a change to `timeline.qnt` that a regression in
`src/timeline.rs` could make too, together with the invariant that has to
report it. `quint verify` has to name that invariant in a counterexample, so
a run that fails for any other reason does not count as a catch.

    python verification/quint/faults.py [--max-steps N]

Exit code 0 means every fault was caught by the invariant it names, 1 means a
fault got through the model, and 2 means a fault could not be checked at all.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
from typing import NamedTuple

HERE = pathlib.Path(__file__).resolve().parent
APALACHE_VERSION = os.getenv("APALACHE_VERSION") or json.loads(
    (HERE / "package.json").read_text(encoding="utf-8")
)["apalacheVersion"]
SOURCE = (HERE / "timeline.qnt").read_text(encoding="utf-8")
QUINT = [shutil.which("npx") or "npx", "--no-install", "quint"]

# `quint verify` prefixes the name of every invariant a counterexample breaks
# with this mark. A failing run that carries no mark failed in its own setup.
BROKEN = "\u274c"


class Fault(NamedTuple):
    """One change to the model, and the invariant that has to catch it."""

    breaks: str
    caught_by: str
    old: str
    new: str
    # How many times `old` must appear, so the fault hits the intended sites.
    occurrences: int = 1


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


def run(command: list[str]) -> tuple[int, str]:
    done = subprocess.run(
        command, cwd=HERE, capture_output=True, text=True, check=False, encoding="utf-8", errors="replace"
    )
    return done.returncode, f"{done.stdout or ''}{done.stderr or ''}".strip()


def broken(output: str) -> set[str]:
    """The invariants the counterexample in `output` breaks."""
    return {
        line.split(BROKEN, 1)[1].strip()
        for line in output.splitlines()
        if BROKEN in line
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--max-steps", default="4", help="steps for `quint verify`")
    options = parser.parse_args()

    # The run's output is UTF-8 and the console may not be: keep the lines
    # readable there instead of dying on the first mark it cannot encode.
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="replace")

    missed = 0
    uninjectable = 0
    for fault in FAULTS:
        count = SOURCE.count(fault.old)
        if count != fault.occurrences:
            print(f"cannot inject: {fault.breaks}: its anchor appears {count} times, not {fault.occurrences}")
            uninjectable += 1
            continue
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "timeline.qnt"
            path.write_text(SOURCE.replace(fault.old, fault.new), encoding="utf-8")
            code, output = run(
                [
                    *QUINT,
                    "verify",
                    f"--max-steps={options.max_steps}",
                    f"--apalache-version={APALACHE_VERSION}",
                    str(path),
                    "--invariants",
                    fault.caught_by,
                ]
            )
        if code != 0 and fault.caught_by in broken(output):
            print(f"caught by {fault.caught_by}: {fault.breaks}")
            continue
        if code == 0:
            print(f"MISSED: {fault.breaks}: {fault.caught_by} still holds")
            print(output)
            missed += 1
            continue
        # No counterexample and no clean model: this fault was not checked, and
        # the next one would not be either.
        print(f"NOT CHECKED: {fault.breaks}: quint verify exited {code} without reporting {fault.caught_by}")
        print(output)
        return 2

    if uninjectable:
        print(f"{uninjectable} fault(s) could not be injected")
        return 2
    if missed:
        print(f"{missed} fault(s) got through the model")
        return 1
    print(f"all {len(FAULTS)} faults caught")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except OSError as error:
        print(f"NOT CHECKED: {error}")
        sys.exit(2)
