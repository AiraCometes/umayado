# Model checking

Two Quint models share this folder and one CI entry, `sh verification/quint/verify.sh`.

## Timeline model

Run `sh verification/quint/verify.sh` with Node 24 and Java 21. The script
installs the locked dependencies and downloads Apalache on first use.
`python verification/quint/faults.py` checks that five mutations are detected.
It checks four transitions per mutation by default. Exit 0 means each
counterexample named the expected invariant. Exit 1 means a mutation passed.
Exit 2 means injection or verification failed. Check the diagnostic before
interpreting the result.

`quint verify` checks the six invariants for up to eight transitions with
packet timestamps from 0 through 5. `quint test` also replays five explicit
traces, including recovery at timestamp 7. Longer simulations sample paths.

The Rust test `quint_loss_traces` replays the same five traces at 1 kHz.
One model tick spans 30 seconds, so two ticks reach the 60-second silence
limit exactly. Rust drains silence in one-second chunks. The model combines
those chunks into one transition. It covers ordered timestamps and unknown
stream length. Short gaps and exact lengths have separate Rust tests.

## Journal model

`journal.qnt` follows the durable journal in `src/resume.rs` and the
publication and settle decisions in `src/app.rs`. One step is one region or one
event: recognising a region and writing its synced record, replaying a record,
opening the journal after a crash, writing the ending, publishing, settling, or
a crash.

The invariants compare the state with a reference, not with another copy of the
same code path:

| Invariant | What it compares |
| --- | --- |
| `recordsAreTheDetectedPrefix` | The records on disk, in order, are the ASR's answers for the first regions, blanks included. A record that moved, vanished, doubled or skipped a blank breaks it. |
| `replayIsTheCommittedPrefix` | This run replayed exactly the records the journal held when it opened, and never its own writes. |
| `theAsrRunsOncePerRegion` | ASR calls equal regions taken minus records replayed, so a committed record is never recognised again. |
| `durableRecordsAreNeverLost` | A crash never removes a record below the durability high-water mark. |
| `theEndingCountsTheLines` | The stored count equals the number of lines the ASR's answers produce, so a blank record is not counted. |
| `theTranscriptIsTheRunsOwn` | A published or settled transcript is the reference transcript: no stale text, no blank line and no line out of order. |
| `anExistingFileSurvives` | A file the program did not write is still what it was. |

`referenceLines` is written out with `select` instead of reusing `render`, so a
broken `render` cannot move both sides of a comparison at once.

The model stops at three regions (`REGIONS`), each blank, text, or stale
because the audio no longer matches. A journal holds at most three records plus
one torn tail. `quint verify` checks every state up to `JOURNAL_MAX_STEPS`, 10
by default: a run publishes within 5 steps, a journal torn by a crash is
rewritten, replayed and published within 10, and an edited transcript is
refused within 8. Set it to 12 to also check a publication after a second crash
during a replay; the run then takes several times longer.

`quint test` replays twelve traces: a torn crash, a complete unsynced record,
replay, a recrash during a replay, blank records, the ending, publication,
settle, an edited transcript, a foreign file, a stale record, and another
input's header. `tamperStale`, `tamperEnding` and `changeIdentity` are not in
`step`: `verify` explores the states the code itself can reach, and those three
model a journal written by another version of the program.

`python verification/quint/journal_faults.py` injects eight regressions a Rust
change could make and requires the invariant it names to report each one. Each
fault carries a step bound just above the shortest path that shows it, and the
script says why. Exit codes match `faults.py`.

The model assumes the ASR answers the same audio with the same text, because
the identity hash pins the input, both models, the DLL and the thread count;
that `sync_all` either keeps a frame whole or leaves it torn; and that records
below a synced one do not reorder. Byte lengths, checksums, the nonce and the
stage file are not modelled. The Rust tests truncate a frame at every offset,
corrupt its last byte, and compare the published bytes.
