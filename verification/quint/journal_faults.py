#!/usr/bin/env python3
"""Runs the journal model against mutations that break what it claims.

Each fault is a change to `journal.qnt` that a regression in `src/resume.rs` or
`src/app.rs` could make too, together with the invariant that has to report it
and how many steps the run needs to reach a state that shows it. `quint verify`
has to name that invariant in a counterexample, so a run that fails for any
other reason does not count as a catch.

    python verification/quint/journal_faults.py

Exit code 0 means every fault was caught by the invariant it names, 1 means a
fault got through the model, and 2 means a fault could not be checked at all.
"""

from __future__ import annotations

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
SOURCE = (HERE / "journal.qnt").read_text(encoding="utf-8")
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
    # How many transitions the counterexample needs. The run publishes at step
    # 6, replays a crashed journal and publishes at step 10, and settles an
    # edited transcript at step 9, so the bounds sit just above each path.
    steps: int
    # How many times `old` must appear, so the fault hits the intended sites.
    occurrences: int = 1


FAULTS: list[Fault] = [
    Fault(
        "a blank record is counted as a line",
        "theEndingCountsTheLines",
        "    ending' = render(truth).length(),",
        "    ending' = truth.length(),",
        6,
    ),
    Fault(
        "a blank record becomes a transcript line",
        "theTranscriptIsTheRunsOwn",
        "  pure def render(l: List[int]): List[int] =\n    l.select(record => record != BLANK)",
        "  pure def render(l: List[int]): List[int] = l",
        7,
    ),
    Fault(
        "a replayed record is recognised again",
        "theAsrRunsOncePerRegion",
        "    replayed' = replayed + 1,\n    asr' = asr,",
        "    replayed' = replayed + 1,\n    asr' = asr + 1,",
        6,
    ),
    Fault(
        "a torn tail is read as a record",
        "recordsAreTheDetectedPrefix",
        "    not(live),\n    identityOk,\n    file' = whole(file),",
        "    not(live),\n    identityOk,\n    file' = file,",
        6,
    ),
    Fault(
        "a torn crash throws the synced records away",
        "durableRecordsAreNeverLost",
        "    file' = if (synced < file.length())\n"
        "      file.replaceAt(file.length() - 1, TORN)\n"
        "    else\n"
        "      file,",
        "    file' = List(),",
        5,
    ),
    Fault(
        "a record is appended over one that was not replayed",
        "recordsAreTheDetectedPrefix",
        "    cursor == whole(file).length(),\n"
        "    file == whole(file),\n"
        "    file' = file.append(truth.nth(cursor)),\n"
        "    synced' = file.length() + 1,",
        "    file == whole(file),\n"
        "    file' = file.append(truth.nth(cursor)),\n"
        "    synced' = file.length() + 1,",
        7,
    ),
    Fault(
        "publishing replaces a file it did not write",
        "anExistingFileSurvives",
        "    ending == lines.length(),\n    out == List(),\n    out' = lines,",
        "    ending == lines.length(),\n    out' = lines,",
        8,
    ),
    Fault(
        "settling trusts the count but not the bytes",
        "theTranscriptIsTheRunsOwn",
        "  val settleReady =\n"
        "    out != List() and\n"
        "      ending != -1 and\n"
        "      ending == lines.length() and\n"
        "      out == lines",
        "  val settleReady =\n"
        "    out != List() and\n"
        "      ending != -1 and\n"
        "      ending == lines.length()",
        10,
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
        steps = fault.steps
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "journal.qnt"
            path.write_text(SOURCE.replace(fault.old, fault.new), encoding="utf-8")
            code, output = run(
                [
                    *QUINT,
                    "verify",
                    f"--max-steps={steps}",
                    f"--apalache-version={APALACHE_VERSION}",
                    str(path),
                    "--invariants",
                    fault.caught_by,
                ]
            )
        if code != 0 and fault.caught_by in broken(output):
            print(f"caught by {fault.caught_by}: {fault.breaks} (within {steps} steps)")
            continue
        if code == 0:
            print(f"MISSED: {fault.breaks}: {fault.caught_by} still holds within {steps} steps")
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
