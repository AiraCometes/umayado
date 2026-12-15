#!/usr/bin/env python3
"""Runs the journal model against mutations that break what it claims.

Each fault is a change to `journal.qnt` that a regression in `src/resume.rs` or
`src/app.rs` could make too, together with the invariant that has to report it
and the step bound that reaches a state showing it. `quint verify` has to name
that invariant in a counterexample, so a run that fails for any other reason
does not count as a catch.

    python verification/quint/journal_faults.py [--check-anchors] [--max-steps N]

The bounds are the shortest paths that show each fault: one step less and the
named invariant holds. The faults whose guard only a journal from another
version of the program can reach start from `damagedInit`, which is the
initializer `verify.sh` also runs. See `mutations.py` for the flags, the exit
codes and the reporting.
"""

from __future__ import annotations

from mutations import Fault, main

FAULTS: list[Fault] = [
    Fault(
        "a blank record is counted as a line",
        "theEndingCountsTheLines",
        '      .with("ending", count)',
        '      .with("ending", s.taken.length())',
        steps=4,
    ),
    Fault(
        "a blank record becomes a transcript line",
        "theTranscriptIsTheRunsOwn",
        "  pure def render(l: List[int]): List[int] =\n"
        "    l.select(record => record != BLANK)",
        "  pure def render(l: List[int]): List[int] = l",
        steps=5,
    ),
    Fault(
        "a replayed record is recognised again",
        "theAsrRunsOncePerRegion",
        '      .with("taken", s.taken.append(s.file.nth(cursor)))\n'
        '      .with("replayed", s.replayed + 1),',
        '      .with("taken", s.taken.append(s.file.nth(cursor)))\n'
        '      .with("replayed", s.replayed + 1)\n'
        '      .with("asr", s.asr + 1),',
        steps=4,
    ),
    Fault(
        "a torn tail is read as a record",
        "recordsAreTheDetectedPrefix",
        '      .with("file", withoutTornTail(s.file))',
        '      .with("file", s.file)',
        steps=3,
    ),
    Fault(
        "a torn crash throws the synced records away",
        "durableRecordsAreNeverLost",
        '      .with("file", afterCrash(s.file, s.synced))',
        '      .with("file", List())',
        steps=2,
    ),
    Fault(
        "a record is appended over one that was not replayed",
        "recordsAreTheDetectedPrefix",
        "    cursor == withoutTornTail(s.file).length(),\n"
        "    s.file == withoutTornTail(s.file),\n"
        "    s' = s\n"
        '      .with("taken", s.taken.append(truth.nth(cursor)))\n'
        '      .with("file", s.file.append(truth.nth(cursor)))\n'
        '      .with("synced", s.file.length() + 1)',
        "    s.file == withoutTornTail(s.file),\n"
        "    s' = s\n"
        '      .with("taken", s.taken.append(truth.nth(cursor)))\n'
        '      .with("file", s.file.append(truth.nth(cursor)))\n'
        '      .with("synced", s.file.length() + 1)',
        steps=4,
    ),
    Fault(
        "a run with no speech ends and publishes an empty transcript",
        "theTranscriptIsTheRunsOwn",
        "  val heard = count > 0",
        "  val heard = true",
        steps=5,
    ),
    Fault(
        "publishing replaces a file it did not write",
        "anExistingFileSurvives",
        "    s.ending == renderedLines.length(),\n    s.out == Absent,",
        "    s.ending == renderedLines.length(),",
        steps=6,
    ),
    Fault(
        "settling trusts the count but not the bytes",
        "theTranscriptIsTheRunsOwn",
        "    s.out == Present(renderedLines),\n    s.file == withoutTornTail(s.file),",
        "    s.file == withoutTornTail(s.file),",
        steps=8,
    ),
    Fault(
        "a run opens a journal while the output is already there",
        "aRunStartsWithoutAnOutput",
        "    s.phase == IDLE,\n    s.identityOk,\n    s.out == Absent,",
        "    s.phase == IDLE,\n    s.identityOk,",
        steps=1,
        init="damagedInit",
    ),
    Fault(
        "a stale record is replayed as this run's own",
        "takenIsTheReferencePrefix",
        "    s.file.nth(cursor) == truth.nth(cursor),\n",
        "",
        steps=2,
        init="damagedInit",
    ),
    Fault(
        "publishing accepts an ending that contradicts the records",
        "aDamagedJournalIsRefused",
        "    s.ending == renderedLines.length(),\n    s.out == Absent,",
        "    s.out == Absent,",
        steps=5,
        init="damagedInit",
    ),
    Fault(
        "settling accepts an ending that contradicts the records",
        "aDamagedJournalIsRefused",
        "    s.ending != -1,\n    s.ending == renderedLines.length(),\n  }",
        "    s.ending != -1,\n  }",
        steps=2,
        init="damagedInit",
    ),
    Fault(
        "a journal from another input is opened",
        "aForeignHeaderIsNeverRead",
        "    s.phase == IDLE,\n    s.identityOk,\n    s.out == Absent,",
        "    s.phase == IDLE,\n    s.out == Absent,",
        steps=1,
        init="damagedInit",
    ),
    Fault(
        "a journal from another input is probed when the output is there",
        "aForeignHeaderIsNeverRead",
        "  action probe = all {\n"
        "    s.phase == IDLE,\n"
        "    s.identityOk,\n"
        "    s.out != Absent,",
        "  action probe = all {\n"
        "    s.phase == IDLE,\n"
        "    s.out != Absent,",
        steps=1,
        init="damagedInit",
    ),
    Fault(
        "NoSpeech discards a run that heard text",
        "noSpeechDiscardsOnlyAFinishedBlankRun",
        "  action noSpeech = all {\n"
        "    s.phase == RUNNING,\n"
        "    cursor == REGIONS,\n"
        "    not(heard),",
        "  action noSpeech = all {\n"
        "    s.phase == RUNNING,\n"
        "    cursor == REGIONS,",
        steps=4,
    ),
    Fault(
        "NoSpeech discards before every region is taken",
        "noSpeechDiscardsOnlyAFinishedBlankRun",
        "  action noSpeech = all {\n"
        "    s.phase == RUNNING,\n"
        "    cursor == REGIONS,\n"
        "    not(heard),",
        "  action noSpeech = all {\n"
        "    s.phase == RUNNING,\n"
        "    not(heard),",
        steps=1,
    ),
]


if __name__ == "__main__":
    raise SystemExit(main(FAULTS, "journal.qnt", __doc__ or ""))
