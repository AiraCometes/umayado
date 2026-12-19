#!/usr/bin/env python3
"""Runs the diarization model against mutations that break what it claims.

Each fault is a change to `diarization.qnt` that a regression in
`umayado-core/src/speakers.rs`, `src/resume.rs` or `src/app.rs` could make too. See
`mutations.py` for the flags and exit codes.

    python verification/quint/diarization_faults.py [--check-anchors] [--max-steps N]
"""

from __future__ import annotations

from mutations import Fault, main

FAULTS: list[Fault] = [
    Fault(
        "a replayed turn is not compared with the saved one",
        "aJournalHoldsOneNumberingOfOneKey",
        "    s.file.nth(s.cursor) == events.nth(s.cursor),\n",
        "    isText(s.file.nth(s.cursor)) == isText(events.nth(s.cursor)),\n",
        steps=8,
    ),
    Fault(
        "a run with speakers continues a plain journal",
        "aJournalHoldsOneNumberingOfOneKey",
        "    s.key == NO_KEY or s.key == mode,\n",
        "",
        steps=4,
    ),
    Fault(
        "the model's own number is shown",
        "theTranscriptNamesTheSamePeople",
        "        val number = position(made.named, speaker)\n",
        "        val number = speaker + 1\n",
        steps=8,
    ),
    Fault(
        "the lines are written before the last turn settles",
        "theTranscriptNamesTheSamePeople",
        "    s.running,\n    s.cursor == events.length(),\n",
        "    s.running,\n    texts(s.file) == REGIONS,\n",
        steps=7,
    ),
    Fault(
        "a replayed region is recognised again",
        "theAsrRunsOnlyForUnsavedRegions",
        '    s\' = s.with("cursor", s.cursor + 1),\n',
        '    s\' = s.with("cursor", s.cursor + 1).with("asr", s.asr + 1),\n',
        steps=5,
    ),
    Fault(
        "a crash loses a synced region",
        "durableEventsAreNeverLost",
        "    s.synced <= kept,\n",
        "",
        steps=3,
    ),
]

if __name__ == "__main__":
    raise SystemExit(main(FAULTS, "diarization.qnt", __doc__ or ""))
