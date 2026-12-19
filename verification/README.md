# Checking the audio clock, recovery, model choice and speakers

Run the commands from the repository root. CI runs each verifier in a separate job.

| Check | Command | Coverage |
| --- | --- | --- |
| Rust and `proptest` | `cargo test --workspace --lib` | Deterministic tests for the conversions, speaker lines and saved turns, plus `proptest` properties on the real Rust code: the `Timeline` state machine against a reference oracle, parser fuzz-style checks on GGUF headers and journal frames, records and arbitrary journal bodies, window and span invariants, and speaker numbering and transcript properties. Replays four journal recovery traces from Quint. The Windows job also runs `cargo test -p umayado --test managed_models`. |
| Miri (nightly) | `cargo +nightly miri test --workspace --lib` | Checks undefined behaviour and `unsafe` code across the workspace library tests under Miri. |
| Kani 0.68.0 on Linux | `cargo kani --workspace -Z stubbing` | Checks the full-domain bit, integer and decoder proofs: sample ranges and span overlap and placement in `crates/umayado-core/src/lib.rs`; the clock and gap policy in `crates/umayado-decode/src/timeline.rs`; `Boundary::decode` and `Settled::decode` in `crates/umayado/src/resume.rs` (a decoded boundary is accepted exactly when `start < end && end <= pushed`, preserving the ordinal, span, pushed sample count and audio hash; a decoded turn is accepted exactly when `start < end`, preserving its ordinal, span and speaker) and that no single bit flip in a header aliases another frame kind; in `crates/umayado/src/speakers.rs` that a whole is a large enough share at any length, two speakers are never both the only one without an overlap, and removing padding leaves a non-empty span inside its region; and whether a tensor starts inside its file in `crates/umayado-models/src/gguf.rs`. |
| Lean 4.34.1 | `(cd verification/lean && lean -DwarningAsError=true TickRounding.lean)` | Proves unbounded `u128` integer rounding and `i64` saturation for `frames_to_ticks` in `TickRounding.lean`. The file ends with a built-in `run_cmd` audit that walks every constant defined in the module with `Lean.collectAxioms` and rejects any axiom outside `propext`, `Classical.choice`, and `Quot.sound`. |
| Quint | `sh verification/quint/verify.sh` | Checks the three nondeterministic state-machine models within the [model bounds](quint/README.md): the recovery journal's durable prefix, replay without the ASR, accumulated line count, `NoSpeech` discard, publication, settle and refusals, both from a fresh run and from a journal another version of the program left; the models a job fixes, loads and records with under file replacement (TOCTOU); and a journal with speakers that keeps one numbering of its turns. The same entry checks that every mutation still finds its anchor. |
| `cargo-mutants` | `cargo mutants --workspace` | Real-code mutation testing on the Rust workspace. CI runs `cargo mutants --workspace --no-shuffle --timeout 120` on demand and weekly in `.github/workflows/mutants.yml`. |

The three finite-domain Kani harnesses moved to Rust unit tests: the
model-choice proofs now exhaust the three-model and three-candidate cases in
`crates/umayado-models/src/models_tests.rs`, and the six-packet lost-stretch
count proof became an exhaustive Rust test in
`crates/umayado-decode/src/timeline.rs`. `timeline.qnt` and `faults.py` were
removed; the timeline is covered by the real-code `proptest` state machine in
`crates/umayado-decode/src/timeline.rs` against a separate reference oracle.

## Verification pipeline

`hk.pkl` in the repository root defines the hook stages, with tool versions
pinned in `mise.toml`.

| Stage | Hook | Checks |
| --- | --- | --- |
| Fix | `fix` | `cargo fmt --all` and `taplo fmt` |
| Commit and check | `check`, `pre-commit` | `cargo fmt`, `taplo fmt`, `gitleaks` (whole-tree dir scan on `check`, staged scan on `pre-commit`), `cargo clippy`, `cargo nextest --profile fast --lib`, `cargo shear`, `quint typecheck` |
| Push | `pre-push` | Format checks, Clippy, full `cargo nextest --lib`, Miri, Quint tests + anchor checks, Lean check with built-in axiom audit, `cargo deny`, Linux Kani |
| Formal | `ci-formal` / `HK_PROFILE=formal` | Lean check with built-in axiom audit, Linux Kani, Miri, Quint full suite, `cargo shear`, `cargo deny` |

### Escalation ladder

Use the smallest tool that proves the property. Miri finds undefined behaviour
and `unsafe` misuse in the Rust tests. Kani checks full-domain bit, integer and
decoder properties that finite test inputs cannot cover. `proptest` checks
state-machine and parser properties on the real Rust code over generated
inputs. Quint model-checks the three nondeterministic crash, TOCTOU and
diarization state machines and their fault anchors. Lean 4 is reserved for
unbounded `u128` arithmetic in `TickRounding.lean`; its built-in
`Lean.collectAxioms` audit rejects any axiom outside `propext`,
`Classical.choice`, and `Quot.sound`. `cargo-mutants` mutates the real Rust code
to check that the tests detect behavioural regressions.

Removed verifiers: Anneal MIR capture, the unused Verus hook, `Recovery.lean`
(its journal properties live in `quint/journal.qnt` and the Rust tests),
`check_axioms.py` (replaced by the built-in Lean module audit), and
`timeline.qnt` with `faults.py` (replaced by the real-code `proptest` timeline
state machine).

The `repo_lint` job in `ci.yml` runs TOML formatting, `cargo shear`,
`cargo deny check`, `hk validate`, and a secret scan (`gitleaks git --redact
--verbose --no-banner` followed by `hk check --all --step gitleaks --safe`, the
same whole-tree dir scan as `check`) on pull requests and pushes. The
`workflow_lint` job runs actionlint, pinact and zizmor on every workflow.

## Recovery and publication

`quint/journal.qnt` models the durable journal in `crates/umayado/src/resume.rs`,
the publication and settle decisions in `crates/umayado/src/app.rs`, and the
`NoSpeech` refusal in `crates/umayado/src/pipeline.rs`. See
[quint/README.md](quint/README.md) for its invariants, damaged starting
journals, step bounds and assumptions. The Rust tests in
`crates/umayado/src/resume_tests.rs` truncate a frame at every offset, corrupt
its last byte, kill real processes and replay `quint_journal_recovery_traces`.

## Choosing a model

The model-choice decisions in `crates/umayado-models/src/lib.rs` are checked by
the Rust unit tests in `crates/umayado-models/src/models_tests.rs` (including
`the_decisions_keep_their_promises_for_every_three_models`, which shares
`promises::of_best_fit` and `promises::of_one_content`) and by
`quint/models.qnt`. They check `best_fit` for three files and `one_content` for
three candidates when any candidate cannot be read, including the exhaustive
216 model cases and 320 content cases. A hashless choice must point to a
readable candidate even when all three candidates have the same read result.
The `proptest` properties in `crates/umayado-models/src/gguf.rs` parse arbitrary,
mutated, truncated, non-UTF-8 and huge-count headers, and Kani still checks that
a tensor starts inside its file.

`models.qnt` covers files that change between pinning and loading, a selected
candidate that cannot be read, and keeping one model pair per journal.
`python verification/quint/models_faults.py` injects eight regressions, each
with the step bound that shows it. CI runs it with `--check-anchors`.

The unit tests in `crates/umayado-models/src/models_tests.rs` cover the GGUF
reader, the held file, unreadable candidates, a failed directory entry fetch
and a failed file type fetch during `Catalog::scan`, and the real journal. On
Windows, an exclusive lock can prevent `Catalog::scan` from reading a header.
The scan records the path in `Catalog::unusable` and excludes the file from ID
matching, so without a hash another file with the same ID and different content
can be selected without warning. Directory enumeration failures during
`Catalog::scan` are outside the Rust tests and the Quint model. No check here reads the
weights. A file whose weights are damaged is listed like any other, and only a
selector with its SHA-256 refuses it. A file cut inside its last tensor is
listed too, and the engine refuses it.

## Diarization

Kani checks `a_whole_is_a_large_enough_share_at_any_length`,
`two_speakers_are_never_both_the_only_one`, and
`padding_is_removed_only_from_a_region_that_keeps_speech` in
`crates/umayado/src/speakers.rs`. In `crates/umayado/src/resume.rs`, Kani
checks `decoded_turn_is_nonempty_and_the_one_saved` for `Settled::decode` and
`no_single_bit_flip_in_header_aliases_another_frame_kind` for the frame kind
tags.

`diarization.qnt` follows turns and regions saved in the order the run meets
them, a turn settling before or after its region, the model numbering the two
people the other way round in another run, and refusal of a journal written
with another numbering. It models whole-frame prefix crashes and conservatively
treats unsynced turns as droppable. `Kind::Turns` writes one batch frame synced
with `File::sync_all` under the same single-frame crash assumption as plain
records above. Byte-level truncation and header bit flips are covered by
`crates/umayado/src/resume_speakers_tests.rs`, and speaker ranking, overlap,
and numbering properties are covered by `crates/umayado/src/speakers_tests.rs`.
`python verification/quint/diarization_faults.py` injects six regressions, each
with the step bound that shows it. CI runs it with `--check-anchors`.

## Checking the workflows

Run these commands from the repository root. CI runs all three in the single
`workflow_lint` Linux job.

| Check | Command | Coverage |
| --- | --- | --- |
| actionlint 1.7.12 | `actionlint -no-color` | Workflow syntax, expressions, job dependencies, and shell scripts when ShellCheck is installed. |
| pinact 5.0.2 | `pinact run --check --verify-comment` | Checks action commit pins and their version comments. |
| zizmor 1.33.1 | `uvx zizmor@1.33.1 --no-progress --persona=regular .` | Audits workflow permissions, credentials, action references, and other security risks. |

## Running the real-model tests

Run the ignored end-to-end tests with these environment variables:

```text
set UMAYADO_DLL=...\speech.dll
set UMAYADO_ASR=...\Haas-616M-ja-dialogue-v1.0-Q8_0.gguf
set UMAYADO_VAD=...\silero-vad-309K-v6.2-F32.gguf
set UMAYADO_DIARIZATION=...\diarization.gguf
set UMAYADO_MEDIA=...\mf\in
set UMAYADO_MODELS=...\models
set UMAYADO_ASR_ID=dena-ai/Haas-ja-v1.0-dialogue@v1.0:Q8_0
set UMAYADO_ASR_ID_B=third-intelligence/Haas-ja-v1.0@v1.0:Q8_0
set UMAYADO_VAD_ID=snakers4/silero-vad@v6.2:F32
cargo test --release -p umayado --test real_models -- --ignored --nocapture
```

The four fixture variables are required by tests that use the fixtures.
`UMAYADO_DIARIZATION` is required by the speaker tests. The model-switching test
also requires the four model-ID variables and `UMAYADO_MODELS`. `UMAYADO_LONG`
optionally names a one-hour recording for the memory test.

## Keeping the models aligned

- When `frames_to_ticks` changes, compare the Rust expression with `nearestTick` and `framesToTicks` in `lean/TickRounding.lean`. The half-tick bound applies before saturation. The Rust test `a_frame_length_is_rounded_to_the_nearest_tick` checks every frame count from 0 through 2,000,000 for 12 time-base and rate pairs. The bound alone permits either direction at a tie.
- Kani substitutes a nonnegative length for `frames_to_ticks` in the clock monotonicity check. Two gap checks substitute an arbitrary sample count for `ticks_to_samples`. Review the stubs if either conversion changes its range.
- When `arrive`, `note_lost` or `drain` changes, update the reference oracle, the `TimelineEvent` state-machine proptest, and the exhaustive six-packet test in `crates/umayado-decode/src/timeline.rs`.
- When a record, the ending frame, `render_stage`, `settle`, the `NoSpeech` refusal or `transcribe`'s output checks change, update `journal.qnt`, `journal_faults.py`, `quint_journal_recovery_traces`, and the journal parser proptests in `crates/umayado/src/resume_tests.rs`. The journal model assumes the ASR gives the same text for the same audio, which the identity hash pins, and treats one record as one step. Keep `render` compared with the separately written `referenceLines`, keep whitespace trimming on the Rust Unicode `White_Space` set (U+200B is not whitespace) and line breaks rendered as spaces, keep the detected-region boundaries aligned with `Pass::emit` clamping each span to `pushed` and skipping the empty results, keep `Boundary::Valid` aligned with the Kani check on `Boundary::decode`, keep terminal transitions requiring every record consumed, and keep the `NoSpeech` discard flags on the state before the discard clears the journal.
- When `Catalog::pin`, `best_fit`, `one_content`, or the order of fixing, loading and opening the journal in `transcribe` changes, update `quint/models.qnt`, `models_faults.py`, the GGUF header proptests in `crates/umayado-models/src/gguf.rs`, and the Rust unit tests in `crates/umayado-models/src/models_tests.rs`.
- When speaker ranking, numbering, or turn persistence in `crates/umayado/src/speakers.rs` or `crates/umayado/src/resume.rs` changes, update `quint/diarization.qnt`, `diarization_faults.py`, Kani checks, and the speaker test suites.

## Checking that failures are detected

Use a disposable copy for checks 1 to 3 and 7. Run each original command successfully before changing the copy.

1. In `next_start`, replace `pts.saturating_add(length)` with `pts + length`. Kani should report addition overflow in `the_clock_never_moves_backwards`.
2. In `nearestTick`, replace `(n + p / 2) / p` with `n / p`. Lean should reject `roundedTicks_error`.
3. In `TickRounding.lean`, add an axiom or a theorem proved by `sorry` before the final `run_cmd`. `lean -DwarningAsError=true TickRounding.lean` should fail the module axiom audit because `Lean.collectAxioms` reports the new axiom (or `sorryAx`) outside the three allowed axioms.
4. Run `python verification/quint/journal_faults.py`. Each of the 17 journal mutations must violate its named invariant within its step bound. CI runs the script with `--check-anchors` to check that each mutation still matches the model.
5. Run `python verification/quint/models_faults.py`. Each of the eight mutations must violate its named invariant within its step bound.
6. Run `python verification/quint/diarization_faults.py`. Each of the six mutations must violate its named invariant within its step bound.
7. In `crates/umayado-models/src/lib.rs`'s `best_fit`, try `Fit::Short` before `Fit::Whole`. The unit test named above should fail.
