#!/usr/bin/env python3
"""Runs a Quint model against mutations that break what it claims.

Each fault is a change to a model that a regression in the Rust it follows
could make too, together with the invariant that has to report it, the step
bound that reaches a state showing it, and the initializer to start from.
`quint verify` has to name that invariant in a counterexample, so a run that
fails for any other reason does not count as a catch.

`faults.py` and `journal_faults.py` each list their model's faults and share
this runner:

    python verification/quint/faults.py [--check-anchors] [--max-steps N]

Exit code 0 means every fault was caught by the invariant it names, 1 means a
fault got through the model, and 2 means a fault could not be checked at all.
`--check-anchors` checks that every fault still finds its anchor in the model
exactly as often as it expects, without calling Apalache. `verify.sh` runs it
on every CI run; the full injection is the slower step above it.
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
    # How many transitions the shortest path that shows this fault needs, and
    # the initializer to start from. Zero takes the script's default bound.
    steps: int = 0
    init: str = "init"


def anchors(faults: list[Fault], source: str) -> int:
    """Report every fault whose anchor no longer appears as often as it
    expects, and return how many there were. A model edit that changes one of
    these lines stops the fault from testing anything: `replace` would leave
    the model unchanged and `quint verify` would pass."""
    missing = 0
    for fault in faults:
        count = source.count(fault.old)
        if count != fault.occurrences:
            print(
                f"cannot inject: {fault.breaks}: its anchor appears {count} times, "
                f"not {fault.occurrences}"
            )
            missing += 1
    return missing


def run(command: list[str]) -> tuple[int, str]:
    done = subprocess.run(
        command,
        cwd=HERE,
        capture_output=True,
        text=True,
        check=False,
        encoding="utf-8",
        errors="replace",
    )
    return done.returncode, f"{done.stdout or ''}{done.stderr or ''}".strip()


def broken(output: str) -> set[str]:
    """The invariants the counterexample in `output` breaks."""
    return {
        line.split(BROKEN, 1)[1].strip() for line in output.splitlines() if BROKEN in line
    }


def injected(fault: Fault, source: str, model: str, steps: int) -> tuple[int, str]:
    """Run `quint verify` on the model with this fault injected. The copy keeps
    the model's file name, which is how quint finds its module."""
    with tempfile.TemporaryDirectory() as directory:
        path = pathlib.Path(directory) / model
        path.write_text(source.replace(fault.old, fault.new), encoding="utf-8")
        return run(
            [
                *QUINT,
                "verify",
                f"--max-steps={steps}",
                f"--apalache-version={APALACHE_VERSION}",
                f"--init={fault.init}",
                # The file comes before `--invariants`, which would take a
                # trailing file name as one more invariant name.
                str(path),
                "--invariants",
                fault.caught_by,
            ]
        )


def main(
    faults: list[Fault],
    model: str,
    description: str,
    default_steps: int = 0,
) -> int:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument(
        "--check-anchors",
        action="store_true",
        help="check every fault's anchor and stop before Apalache runs",
    )
    parser.add_argument(
        "--max-steps",
        default=None,
        help="steps for `quint verify`, overriding the bound of every fault",
    )
    options = parser.parse_args()

    # The run's output is UTF-8 and the console may not be: keep the lines
    # readable there instead of dying on the first mark it cannot encode.
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="replace")

    source = (HERE / model).read_text(encoding="utf-8")
    missing = anchors(faults, source)
    if missing:
        print(f"{missing} fault(s) could not be injected")
        return 2
    if options.check_anchors:
        print(f"all {len(faults)} fault anchors still match {model}")
        return 0

    missed = 0
    for fault in faults:
        within = int(options.max_steps) if options.max_steps else fault.steps or default_steps
        code, output = injected(fault, source, model, within)
        if code != 0 and fault.caught_by in broken(output):
            print(f"caught by {fault.caught_by}: {fault.breaks} (within {within} steps)")
            continue
        if code == 0:
            print(f"MISSED: {fault.breaks}: {fault.caught_by} still holds within {within} steps")
            print(output)
            missed += 1
            continue
        # No counterexample and no clean model: this fault was not checked, and
        # the next one would not be either.
        print(
            f"NOT CHECKED: {fault.breaks}: quint verify exited {code} "
            f"without reporting {fault.caught_by}"
        )
        print(output)
        return 2

    if missed:
        print(f"{missed} fault(s) got through the model")
        return 1
    print(f"all {len(faults)} faults caught")
    return 0
