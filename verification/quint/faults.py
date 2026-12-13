#!/usr/bin/env python3
"""Runs the timeline model against mutations that break what it claims.

Each fault is a change to `timeline.qnt` that a regression in
`src/timeline.rs` could make too. The model has to catch every one of them,
with `quint test` or with `quint verify`, or the invariant that was supposed to
check it has a hole.

    python3 faults.py [--max-steps N]

Exit code 0 means every fault was caught. A fault that gets through is printed
and makes the script fail.
"""

from __future__ import annotations

import argparse
import pathlib
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
SOURCE = (HERE / "timeline.qnt").read_text(encoding="utf-8")
QUINT = ["npx", "--no-install", "quint"]

INVARIANTS = [
    "clockAccounts",
    "reportIsOneStretch",
    "lostIsReported",
    "silenceIsReported",
    "reportIsInsideTheStream",
    "noClockBeforeAudio",
]

# (what the fault breaks, text to replace, its replacement, how many times that
# text must appear)
FAULTS: list[tuple[str, str, str, int]] = [
    (
        "a stretch of losses is counted once",
        "count' = if (lost) count else count + 1",
        "count' = count + 1",
        1,
    ),
    (
        "a packet ends the stretch it arrived during",
        "      lost' = false,\n"
        "      // The packet ends the stretch that was open, and the hole it pays is a\n",
        "      lost' = true,\n"
        "      // The packet ends the stretch that was open, and the hole it pays is a\n",
        1,
    ),
    (
        "a hole is paid exactly once",
        "owed' = if (pays) owed + hole else owed,",
        "owed' = if (pays) owed + 2 * hole else owed,",
        2,
    ),
    (
        "a hole that is paid is reported as damage",
        "val reports = (pays or corrupt) and not(lost)",
        "val reports = corrupt and not(lost)",
        2,
    ),
    (
        "a lost first packet is measured from where the audio starts",
        "if (clock == -1 and lost) ORIGIN else clock",
        "clock",
        1,
    ),
]


def run(command: list[str]) -> tuple[int, str]:
    done = subprocess.run(
        command, cwd=HERE, capture_output=True, text=True, check=False, encoding="utf-8", errors="replace"
    )
    return done.returncode, f"{done.stdout or ''}{done.stderr or ''}".strip()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--max-steps", default="4", help="steps for the verify fallback")
    options = parser.parse_args()

    missed = 0
    for name, old, new, expected in FAULTS:
        count = SOURCE.count(old)
        if count != expected:
            print(f"cannot inject: {name}: its anchor appears {count} times, not {expected}")
            missed += 1
            continue
        with tempfile.TemporaryDirectory() as directory:
            path = pathlib.Path(directory) / "timeline.qnt"
            path.write_text(SOURCE.replace(old, new), encoding="utf-8")
            code, output = run(
                [
                    *QUINT,
                    "verify",
                    f"--max-steps={options.max_steps}",
                    "--apalache-version=0.62.4",
                    str(path),
                    "--invariants",
                    *INVARIANTS,
                ]
            )
            if code != 0:
                print(f"caught by an invariant:  {name}")
                for line in output.splitlines():
                    if "\u274c" in line:
                        # The console may not be UTF-8: keep the name, drop the mark.
                        name_only = line.strip().replace("\u274c", "").strip()
                        print(f"                         {name_only}")
                continue
            code, _ = run([*QUINT, "test", str(path)])
            if code != 0:
                print(f"caught by a run:         {name}")
                continue
            print(f"MISSED:                  {name}")
            print(output)
            missed += 1

    if missed:
        print(f"{missed} fault(s) got through the model")
        return 1
    print(f"all {len(FAULTS)} faults caught")
    return 0


if __name__ == "__main__":
    sys.exit(main())
