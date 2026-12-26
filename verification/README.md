# Checking the audio clock, recovery, model choice and speakers

Run the commands from the repository root. CI runs each verifier in a separate job.

| Check | Command | Coverage |
| --- | --- | --- |
| Rust and `proptest` | `cargo test --workspace --lib` | Deterministic tests for the conversions, speaker lines and saved turns, plus `proptest` properties on the real Rust code: the `Timeline` state machine against an independent reference oracle over 1 kHz/1/1000, 16 kHz/1/16000, 48 kHz/1/90000 and 44.1 kHz/1/10_000_000 clocks, parser fuzz-style checks on GGUF headers and journal frames, records and arbitrary journal bodies, window and span invariants, and speaker numbering and transcript properties. It also checks the session queue rules against an exhaustive and randomized world model and `proptest` properties for limit changes, reordering, take-out undo, restored order, output and session name numbering, list sections and filters, saved-session round trips, old saved session files, and cut or altered queue files that keep their damaged copy without losing a session. Replays four journal recovery traces from Quint. The Windows job also runs `cargo test -p umayado --test managed_models`. |
| Miri (nightly) | `cargo +nightly miri test --workspace --lib` | Checks undefined behaviour and `unsafe` code across the workspace library tests under Miri. |
| Kani 0.68.0 on Linux | `cargo kani --workspace -Z stubbing` | Checks the 35 full-domain bit, integer, edit-history, shortcut and decoder proofs. `crates/umayado-core/src/lib.rs` has four (`sample_range_bounds`, `spans_overlap_when_they_share_a_sample`, `a_placed_span_lies_inside_its_region`, `sample_range_monotonic`); `crates/umayado-decode/src/timeline.rs` has five (`the_clock_never_moves_backwards`, `the_clock_follows_the_length_the_container_states`, `silence_never_exceeds_the_room_the_file_gives_it`, `a_jump_the_container_rounded_away_owes_no_silence`, `a_known_lost_stretch_is_paid_in_full`); `crates/umayado-models/src/gguf.rs` has one (`a_tensor_starts_inside_the_file_exactly_when_its_offset_does`); `crates/umayado/src/resume.rs` has three (`decoded_region_is_nonempty_and_already_read`, `decoded_turn_is_nonempty_and_the_one_saved`, `no_single_bit_flip_in_header_aliases_another_frame_kind`); and `crates/umayado-core/src/speakers.rs` has three (`a_whole_is_a_large_enough_share_at_any_length`, `two_speakers_are_never_both_the_only_one`, `padding_is_removed_only_from_a_region_that_keeps_speech`). `crates/umayado-ui-model` has nineteen: five in `src/edit.rs` (`history_cursor_never_exceeds_len`, `undo_then_redo_restores_cursor`, `push_truncates_undone_tail_and_sets_cursor_to_len`, `shifted_row_span_never_exceeds_audio_length`, `estimate_inserted_span_stays_within_audio_length`), three each in `src/eta.rs` (`a_pace_stays_bounded_however_long_a_job_runs`, `a_pause_adds_no_working_time`, `replayed_audio_is_never_timed`) and `src/protocol.rs` (`only_a_length_from_one_to_the_limit_is_taken`, `progress_comes_back_as_it_was_sent`, `any_bytes_give_an_ordered_span_or_a_refusal`), two each in `src/projection.rs` (`a_settled_region_never_becomes_provisional_again`, `a_region_without_speakers_is_always_settled`) and `src/shortcuts.rs` (`default_edit_keys_are_all_valid_and_distinct`, `set_always_keeps_all_four_keys_valid_and_distinct`), and one each in `src/theme.rs` (`a_mixed_channel_lies_between_the_two_it_mixes`), `src/jobs.rs` (`threads_beside_stays_between_one_and_alone`), `src/listen.rs` (`round_trip_stays_within_one_sample`), and `src/settings.rs` (`a_short_text_gives_the_limit_only_when_it_is_one_digit_from_one_to_eight`). A decoded boundary is accepted exactly when `start < end && end <= pushed`, preserving the ordinal, span, pushed sample count and audio hash; a decoded turn is accepted exactly when `start < end`, preserving its ordinal, span and speaker. |
| Lean 4.34.1 | `python3 verification/lean/check_axioms.py --all` (Windows: `python verification/lean/check_axioms.py --all`) | Proves two unbounded Lean modules. `TickRounding.lean` covers `u128` integer rounding and `i64` saturation for `frames_to_ticks`; `Recovery.lean` proves the inductive recovery state machine, including records as a prefix of detected regions, replay without recognition, ASR only for uncommitted regions, ending counts, completion, publication, `NoSpeech` discard, refusal of mismatched or surplus records, crash cuts and whitespace/line-break rendering. For every `.lean` file, `check_axioms.py` rejects `debug.skipKernelTC`, `@[extern]`, `@[implemented_by]`, `unsafe` and `#exit`, compiles a temporary copy with `lean -DwarningAsError=true`, and appends a module-wide `Lean.collectAxioms` audit that rejects any axiom outside `propext`, `Classical.choice`, and `Quot.sound`. |
| Quint | `sh verification/quint/verify.sh` | Checks the three nondeterministic state-machine models within the [model bounds](quint/README.md): the recovery journal's durable prefix, replay without the ASR, accumulated line count, `NoSpeech` discard, publication, settle and refusals, both from a fresh run and from a journal another version of the program left; the models a job fixes, loads and records with under file replacement (TOCTOU); and a journal with speakers that keeps one numbering of its turns. The bounds and damaged starting sets cover bounded crash, damaged, settle and refusal behaviour; `Recovery.lean` covers the unbounded inductive recovery proof of the same rules. The same entry checks that every mutation still finds its anchor. |
| `cargo-fuzz (nightly on Linux)` | `for target in saved_session queue_file settings_file worker_messages recognition_journal edits_file; do cargo +nightly fuzz run "$target" -- -max_total_time=30; done` | Runs six libFuzzer targets against saved session files, queue files, settings files, worker protocol frames, recognition journals and edit histories. Each target asserts its round-trip invariant where one exists and checks that arbitrary bytes never panic. CI runs each target for 30 s on Linux (`ubuntu-latest`) because libFuzzer and ASan do not link on Windows MSVC. |
| `cargo-mutants` | `cargo mutants --workspace` | Real-code mutation testing on the twenty-four pure algorithm, protocol, queue and storage modules selected by `.cargo/mutants.toml` (`umayado-core/src/lib.rs`, `speakers.rs`; `umayado-decode/src/timeline.rs`, `priming.rs`, `resample.rs`; `umayado-models/src/gguf.rs`, `lib.rs`; `umayado-sessions/src/lib.rs`; `umayado/src/resume.rs`; and `umayado-ui-model/src/edit.rs`, `eta.rs`, `jobs.rs`, `layout.rs`, `listen.rs`, `live.rs`, `projection.rs`, `protocol.rs`, `session.rs`, `setup.rs`, `settings.rs`, `shelf.rs`, `shortcuts.rs`, `shown.rs`, `theme.rs`). The queue rules and storage run tests all 629 mutants in the changed scope on this host: 515 caught, 77 unviable, and 37 equivalent or only differing on a worker-finished journal or race path not reproducible in the unit tests. Windows-only FFI and CLI glue, test modules and `#[cfg(kani)]`/test-only helpers are excluded. CI runs four shards with `cargo mutants --workspace --no-shuffle --timeout 120 --shard i/4 -- --lib` with a 60-minute timeout per shard in `.github/workflows/weekly.yml` (which also runs weekly advisory audits, full Lean/Quint/Kani/Miri verification, and 120 s deep fuzzing). |

The three finite-domain Kani harnesses moved to Rust exhaustive tests:
`a_chosen_model_does_the_task_and_has_the_closest_name` and
`a_chosen_content_is_the_one_asked_for_or_the_only_one` now exhaust all 216
model cases and 320 content cases in
`crates/umayado-models/src/models_tests.rs`, and
`a_lost_stretch_is_counted_once_however_many_packets_it_swallows` became the
exhaustive six-packet test in `crates/umayado-decode/src/timeline.rs`.
`SessionId::parse` (32-byte lowercase hex, which allocates a `String` on `Ok`)
is checked exhaustively across lengths 0..=64 and every ASCII byte at all 32
positions in `crates/umayado-ui-model/src/session_tests.rs`.
`timeline.qnt` and its `faults.py` were removed; the timeline is covered by the
real-code `proptest` state machine in `crates/umayado-decode/src/timeline.rs`
against a separate reference oracle.

## Verification pipeline

`hk.pkl` in the repository root defines the hook stages, with tool versions
pinned in `mise.toml`.

| Stage | Hook | Checks |
| --- | --- | --- |
| Fix | `fix` | `cargo fmt --all`, `crates/umayado-gui` and `fuzz` `cargo fmt`, and `taplo fmt` over tracked TOML files |
| Commit and check | `check`, `pre-commit` | `cargo fmt` (workspace, `umayado-gui`, `fuzz`), `taplo fmt`, `gitleaks` (whole-tree dir scan on `check`, staged scan on `pre-commit`), `cargo clippy`, Windows `umayado-gui` `clippy` on GUI/model/sessions edits, `cargo nextest --profile fast --lib`, `cargo shear` |
| Push | `pre-push` | Format checks, Clippy, `gitleaks`, `cargo shear`, `cargo deny`, full `cargo nextest --lib`, Windows `umayado-gui` `clippy` + `cargo test` on GUI/workspace edits, Quint tests + anchor checks on `verification/quint/**` edits, `check_axioms.py {{files}}` on `verification/lean/*.lean` edits |
| Formal | `ci-formal` / `HK_PROFILE=formal` | `check_axioms.py --all`, Linux Kani, workspace Miri, Quint full suite, `cargo shear`, `cargo deny` |

### Escalation ladder

Use the smallest tool that proves the property. Miri finds undefined behaviour
and `unsafe` misuse in the Rust tests. Kani checks full-domain bit, integer and
decoder properties that finite test inputs cannot cover. `proptest` checks
state-machine and parser properties on the real Rust code over generated
inputs. Quint model-checks the three nondeterministic crash, TOCTOU and
diarization state machines and their fault anchors. Lean 4 is reserved for the
unbounded proofs: `TickRounding.lean` for `u128` rounding and saturation, and
`Recovery.lean` for inductive recovery. `check_axioms.py` rejects forbidden TCB
constructs in both files, compiles each with `-DwarningAsError=true`, and
appends a module-wide `Lean.collectAxioms` audit that rejects any axiom outside
`propext`, `Classical.choice`, and `Quot.sound`. `cargo-mutants` mutates the
real Rust code to check that the tests detect behavioural regressions.

Removed verifiers: Anneal MIR capture, the unused Verus hook, and
`timeline.qnt` with `faults.py` (replaced by the real-code `proptest` timeline
state machine). `Recovery.lean` and `check_axioms.py` remain: `Recovery.lean`
proves unbounded inductive recovery, `journal.qnt` model-checks bounded crash,
damaged and settle behaviour, and `check_axioms.py` guards both Lean modules.

The `repo_lint` job in `ci.yml` runs `hk check --all --step taplo-fmt`, `cargo shear`,
`cargo deny check`, `hk validate`, and a secret scan (`gitleaks git --redact
--verbose --no-banner` followed by `hk check --all --step gitleaks --safe`, the
same whole-tree dir scan as `check`) on pull requests. GitHub Actions is split
into three tiers: PR checks (`ci.yml` and `quint.yml`, where `lean` and
`quint` skip unchanged model paths while keeping required status checks green),
post-merge checks on `main` (`post-merge.yml`: Linux/Windows/GUI integration
tests with `kache` updates and 30 s parser fuzzing), and weekly scheduled checks
(`weekly.yml`: dependency/advisory audit, full Lean/Quint/Kani/Miri runs, 120 s
deep fuzzing, and 4-shard `cargo-mutants`). The consolidated `workflow_lint` job
runs actionlint, pinact and zizmor on every workflow.

## Recovery and publication

`quint/journal.qnt` models the durable journal in `crates/umayado/src/resume.rs`,
the publication and settle decisions in `crates/umayado/src/app.rs`, and the
`NoSpeech` refusal in `crates/umayado/src/pipeline.rs`. See
[quint/README.md](quint/README.md) for its invariants, damaged starting
journals, step bounds and assumptions. `verification/lean/Recovery.lean`
proves the unbounded inductive version of the same recovery rules over any
number of detected regions: every reachable state preserves the invariant
`records_are_prefix`, `replay_skips_recognition`,
`asr_calls_only_for_uncommitted`, `ending_counts_lines`,
`completed_transcript_matches_continuous`, `recovery_completes`,
`recovery_publishes_nonempty` and `recovery_discards_no_speech`. Quint checks
the bounded crash, damaged-journal, settle and refusal state machine; Lean
checks the unbounded inductive recovery. The Rust tests in
`crates/umayado/src/resume_tests.rs` truncate a frame at every offset, corrupt
its last byte, kill real processes, replay `quint_journal_recovery_traces` and
run parser proptests over records, frames and arbitrary journal bodies.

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
`crates/umayado-core/src/speakers.rs`. In `crates/umayado/src/resume.rs`, Kani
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
and numbering properties are covered by `crates/umayado-core/src/speakers_tests.rs`.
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
- When `arrive`, `note_lost` or `drain` changes, update the independent reference oracle (which covers 1 kHz/1/1000, 16 kHz/1/16000, 48 kHz/1/90000 and 44.1 kHz/1/10_000_000 clocks without calling production conversion helpers), the `TimelineEvent` state-machine proptest, and the exhaustive six-packet test in `crates/umayado-decode/src/timeline.rs`.
- When a record, the ending frame, `render_stage`, `settle`, the `NoSpeech` refusal or `transcribe`'s output checks change, update `Recovery.lean`, `journal.qnt`, `journal_faults.py`, `quint_journal_recovery_traces`, and the journal parser proptests in `crates/umayado/src/resume_tests.rs`. The journal model assumes the ASR gives the same text for the same audio, which the identity hash pins, and treats one record as one step. Keep `render` compared with the separately written `referenceLines`, keep whitespace trimming on the Rust Unicode `White_Space` set (U+200B is not whitespace) and line breaks rendered as spaces, keep the detected-region boundaries aligned with `Pass::emit` clamping each span to `pushed` and skipping the empty results, keep `Boundary::Valid` aligned with the Kani check on `Boundary::decode`, keep terminal transitions requiring every record consumed, and keep the `NoSpeech` discard flags on the state before the discard clears the journal.
- When `Catalog::pin`, `best_fit`, `one_content`, or the order of fixing, loading and opening the journal in `transcribe` changes, update `quint/models.qnt`, `models_faults.py`, the GGUF header proptests in `crates/umayado-models/src/gguf.rs`, and the Rust unit tests in `crates/umayado-models/src/models_tests.rs`.
- When speaker ranking, numbering, or turn persistence in `crates/umayado-core/src/speakers.rs` or `crates/umayado/src/resume.rs` changes, update `quint/diarization.qnt`, `diarization_faults.py`, Kani checks, and the speaker test suites.

## Checking that failures are detected

Use a disposable copy for checks 1 to 3 and 7. Run each original command successfully before changing the copy.

1. In `next_start`, replace `pts.saturating_add(length)` with `pts + length`. Kani should report addition overflow in `the_clock_never_moves_backwards`.
2. In `nearestTick`, replace `(n + p / 2) / p` with `n / p`. Lean should reject `roundedTicks_error`.
3. In `TickRounding.lean` or `Recovery.lean`, add an axiom or a theorem proved by `sorry`. `python verification/lean/check_axioms.py --all` should fail because the appended module-wide `Lean.collectAxioms` audit reports the new axiom (or `sorryAx`) outside the three allowed axioms. Adding `@[implemented_by]`, `@[extern]`, `unsafe`, `debug.skipKernelTC` or `#exit` should also be rejected by the static scan.
4. Run `python verification/quint/journal_faults.py`. Each of the 17 journal mutations must violate its named invariant within its step bound. CI runs the script with `--check-anchors` to check that each mutation still matches the model.
5. Run `python verification/quint/models_faults.py`. Each of the eight mutations must violate its named invariant within its step bound.
6. Run `python verification/quint/diarization_faults.py`. Each of the six mutations must violate its named invariant within its step bound.
7. In `crates/umayado-models/src/lib.rs`'s `best_fit`, try `Fit::Short` before `Fit::Whole`. The unit test named above should fail.
