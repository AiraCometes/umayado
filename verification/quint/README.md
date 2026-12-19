# Model checking

Four Quint models share this folder and the full entry, `sh verification/quint/verify.sh`.
With no argument it runs every check in sequence. CI runs one named check per
matrix job through the same script and keeps the aggregate `quint` check; the
journal's fresh-start verification is split into four `journal-verify-0` through
`journal-verify-3` jobs. The matrix narrows to `tests` only when a pull request
or push changes neither `verification/quint/` nor `.github/workflows/quint.yml`;
any other change, or a comparison that cannot be made, runs all nine checks.
The entry also runs `--check-anchors` on the four mutation
scripts, which only checks that every fault still finds its anchor; a fault that
no longer matches would otherwise leave its model unchanged and its check
passing. The injections themselves need one `quint verify` per fault and are run by hand.

## Timeline model

Run `sh verification/quint/verify.sh` with Node 24 and Java 21. The script
installs the locked dependencies and downloads Apalache on first use.
`sh verification/quint/verify.sh tests` runs with Node 24 and `--backend=rust`
without Java; the Apalache checks require Java 21. `models` and `journal-damaged`
pass `apalache-invariant-after.json` (`search.invariant.mode=after`), which still
checks every state from depth 0 through `--max-steps` once per step after the
transition disjunction.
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

`journal.qnt` follows the durable journal in `src/resume.rs`, the publication
and settle decisions in `src/app.rs`, and the `NoSpeech` refusal in
`src/pipeline.rs`. One step is one region or one event: recognising a region
and writing its synced record, replaying a record, opening the journal after a
crash, writing the ending, publishing, probing a journal when the output is
already there, settling, or a crash.

Two starting sets share the code's own actions. `quint verify` walks `step`
from `init`, a fresh run with no output. `--init=damagedInit` walks the same
`step` from the journals another version of the program can leave: a record
from other audio, an ending that contradicts its records with the output
absent, the same journal after the output was published, a header from another
input with no output, and a header from another input whose records, ending and
output all agree. The run proposes no action the code does not have, so
"nothing accepts that journal" is a statement about the code and not about a
checker.

The invariants compare the state with a reference, not with another copy of the
same code path:

| Invariant | What it compares |
| --- | --- |
| `recordsAreTheDetectedPrefix` | The records on disk, in order, are the ASR's answers for the first regions, blanks included. A record that moved, vanished, doubled or skipped a blank breaks it. |
| `replayIsTheCommittedPrefix` | This run replayed exactly the records the journal held when it opened, and never its own writes. |
| `takenIsTheReferencePrefix` | Every region this run took, replayed or recognised, carries the reference's answer for that region, in order. A replay of a record made from other audio breaks it. |
| `theAsrRunsOncePerRegion` | ASR calls equal regions taken minus records replayed, so a committed record is never recognised again. |
| `durableRecordsAreNeverLost` | A crash never removes a record below the durability high-water mark. |
| `theEndingCountsTheLines` | The stored count equals the number of lines the ASR's answers produce, so a blank record is not counted. |
| `theTranscriptIsTheRunsOwn` | A published or settled transcript is the reference transcript, with at least one line: no stale text, no blank line and no line out of order. |
| `anExistingFileSurvives` | A file the program did not write is still what it was. |
| `aRunStartsWithoutAnOutput` | A run opens the journal only while the output is absent, so an output that is already there is settled or refused, never recognised into. |
| `noSpeechDiscardsOnlyAFinishedBlankRun` | A run discards its journal as `NoSpeech` only after taking every region and only when the reference transcript is empty. |
| `aDamagedJournalIsRefused` | A journal that is not this run's is never published or settled. |
| `aForeignHeaderIsNeverRead` | A journal whose header names another input is never opened, so no region is taken from it. |

`referenceLines` is written out with `select` instead of reusing `render`, so a
broken `render` cannot move both sides of a comparison at once. The ending
count is the one the run accumulates as it takes regions, which is
`run.count`, not a value derived from the reference, so a broken accumulation
shows up. The output is absent or a list of lines, and the two are different
states: an empty transcript is not the same as no file. `discardedEarly` and
`discardedWithSpeech` record the cursor and the reference transcript before
`noSpeech` clears the journal, because the discard removes the synced records
that `durableRecordsAreNeverLost` would otherwise compare.

The model stops at three regions (`REGIONS`), each blank, text, or stale
because the audio no longer matches. A journal holds at most three records plus
one torn tail. `quint verify` checks every state up to `JOURNAL_MAX_STEPS`, 10
by default: a run publishes within 5 steps, a journal torn by a crash is
rewritten, replayed and published within 10, an edited transcript is refused
within 8, and a journal from another version shows its refusal within 5. Set it
to 12 to also check a publication after a second crash during a replay; the run
then takes several times longer. The fresh-start `init` is the disjoint union of
`initPart0` through `initPart3`, which split the masks modulo four so every mask
is covered for any `REGIONS`; CI verifies the four parts with the same
`JOURNAL_MAX_STEPS` and `inv`. The `--init=damagedInit` run uses
`DAMAGED_MAX_STEPS`, 6 by default.

`quint test` replays fifteen traces: a finished run publishing its lines, a
torn crash, a complete unsynced record, a blank record across a crash, a
recrash during a replay, an all-blank run discarded as `NoSpeech`, settle, an
edited transcript, a foreign file before the first record and after the ending,
another input's header, another input's header with matching records, ending and
output, a stale record, an ending that contradicts the run, and an ending that
contradicts a settle. `tamperStale`, `tamperEnding` and `changeIdentity` are not
in `step`: `verify` starts from the states those traces reach instead, and the
three model a journal written by another version of the program.

`python verification/quint/journal_faults.py` injects seventeen regressions a
Rust change could make and requires the invariant it names to report each one.
Each fault carries the shortest step bound that shows it (one step less and the
invariant holds) and the starting set it needs. Each injection needs a separate
verification run, so these checks stay out of CI.

The model assumes the ASR answers the same audio with the same text, because
the identity hash pins the input, both models, the DLL and the thread count;
that `sync_all` either keeps a frame whole or leaves it torn; and that records
below a synced one do not reorder. Byte lengths, checksums, the nonce and the
stage file are not modelled. The Rust tests truncate a frame at every offset,
corrupt its last byte, and compare the published bytes.

The model does not include a crash inside `Journal::end`'s own write and sync:
`append_ending` calls `File::sync_all`, so the model writes the ending in one
step and has no torn-ending state. The Rust test
`a_zeroed_terminal_frame_is_written_again` covers that cut. It also omits
`Journal::finish`'s branch for fewer re-detected regions than records and
`scan_ending`'s branch for data after the ending, because with `REGIONS` fixed
the model cannot hold more records than regions or any record after the ending.

`Journal::new`, called by `Journal::open` and `Journal::probe`, calls
`end_without_zero_padding` only to skip trailing zero bytes when locating the
end of the last written frame; it does not shorten the file. A torn frame is cut by `Journal::cut` when replay reads
`Frame::Torn` in `Journal::text`, or in `Journal::finish` after the last
replayed region, and the cut calls `sync_all`. A complete frame left by a failed
sync is kept and `Journal::open` syncs it before replay.

## Model-choice model

`models.qnt` follows how a job takes its two models: `Catalog::pin` in
`src/models.rs` fixes the contents, then `transcribe` in `src/app.rs` loads
them by path, opens the journal and records with them. Files can be replaced,
removed and restored between any two steps, and a candidate that cannot be read
cannot be fixed. The choice for the next job can change while one runs, as it
will in a GUI. Both kinds of system are starting states: one that keeps a held
file as it is (Windows) and one that does not.

| Invariant | What it says |
| --- | --- |
| `theLoadedModelsAreTheFixedOnes` | The engine runs the contents whose hashes are in the journal's identity. |
| `eachModelDoesItsTask` | A loaded recognizer recognises and a loaded detector detects. |
| `theFixedModelsAreUsable` | A job fixes only candidates that can be read, and its chosen candidates stay readable while it runs. |
| `aJournalHoldsOnePairOfModels` | Every record was made by the pair of contents in the journal's identity. |
| `aTranscriptComesFromOnePairOfModels` | Every line of a published transcript was made by one pair. |
| `noProgressIsLost` | Neither a refusal nor a crash takes a record away. |
| `aHeldFileStays` | Where the system keeps held files, the fixed files do not change during the job. |

`quint verify` checks every state within `MODELS_MAX_STEPS`, 10 by default, for
two recognizers, two detectors, two contents under each name and two regions. A
job that meets another model's journal is refused at step 7. `quint test`
replays six traces: A to B to A with a detector switch, a refusal of B followed
by A resuming, other weights under the same name, a new choice during a job, a
model that is missing or does another task, and a candidate that cannot be read.
`python verification/quint/models_faults.py` injects eight regressions, each
with the step bound that shows it.

The model treats a hash as the content, so it assumes SHA-256 has no collision.
It fixes both models in one step, and the load compares contents where
`PinnedModel::check` compares length, modification time and inode. A file that
cannot be read is tracked by the `usable` map during pin. The model lets a file
become unreadable only while no active job uses it; changes to a fixed file are
covered by `rewrite` and refusal. Names that fit several files are left to the
Lean and Kani checks.

## Diarization model

`diarization.qnt` follows a run that names speakers: `ResumeSpeakers` and
`Journal` in `src/resume.rs` save turns and regions in one ordered journal, and
`Labels` in `src/speakers.rs` numbers the speakers when the transcript is
written. A turn settles before or after the region it belongs to, a crash keeps
any whole frames written since the last sync, and the model may number the two
people the other way round in another run.

| Invariant | What it says |
| --- | --- |
| `aJournalHoldsOneNumberingOfOneKey` | Every saved turn uses one numbering, and a journal holds turns only if it was started with speakers. |
| `theTranscriptNamesTheSamePeople` | A published transcript numbers the people in the order it names them, whichever way the model numbered them. |
| `theAsrRunsOnlyForUnsavedRegions` | A saved region is not recognised again. |
| `durableEventsAreNeverLost` | A crash keeps every synced event. |

`quint verify` checks every state within `DIARIZATION_MAX_STEPS`, 10 by default,
for two people and three regions. A run publishes at step 8, and a journal that
mixes two numberings would show at step 8. `quint test` replays six traces.
`python verification/quint/diarization_faults.py` injects six regressions, each
with the step bound that shows it.

Overlapping and unknown sentences, and several sentences in one region, are left
to the Rust property tests and `verification/lean/Diarization.lean`. Torn frames
and settling after publication follow the journal model, since both kinds of
event use the same frames.
