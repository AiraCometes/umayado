# Checking the audio clock and the recovery journal

Run the commands from the repository root. CI runs each verifier in a separate job.

| Check | Command | Coverage |
| --- | --- | --- |
| Rust | `cargo test --workspace --lib` | Checks the conversions, the speaker lines and the saved turns, and replays five timeline traces and four journal recovery traces from Quint. The Windows job also runs `cargo test -p umayado --test managed_models`. |
| Kani 0.68.0 on Linux | `cargo kani --workspace -Z stubbing` | Checks sample ranges and span overlap and placement in `crates/umayado-core/src/lib.rs`, the clock and gap policy in `crates/umayado-decode/src/timeline.rs`, and `Boundary::decode` and `Settled::decode` in `crates/umayado/src/resume.rs`: a decoded boundary is accepted exactly when `start < end && end <= pushed`, preserving the ordinal, span, pushed sample count and audio hash, and a decoded turn is accepted exactly when `start < end`, preserving its ordinal, span and speaker. Also checks in `crates/umayado/src/speakers.rs` that a whole is a large enough share at any length, two speakers are never both the only one without an overlap, and removing padding leaves a non-empty span inside its region. Checks the model-choice decisions in `crates/umayado-models/src/lib.rs`: the fit for three files, and the content chosen for three candidates when any of them cannot be read, plus whether a tensor starts inside its file in `crates/umayado-models/src/gguf.rs`. |
| Lean 4.34.1 with elan | `(cd verification/lean && lean -DwarningAsError=true TickRounding.lean && lean -DwarningAsError=true Recovery.lean)` | Proves unbounded `u128` integer rounding and `i64` saturation for `frames_to_ticks` in `TickRounding.lean` and unbounded inductive recovery over arbitrary region lists in `Recovery.lean`. |
| Quint | `sh verification/quint/verify.sh` | Checks loss reporting and silence accounting in the timeline model, the journal's durable prefix, replay without the ASR, accumulated line count, `NoSpeech` discard, publication, settle and refusals, both from a fresh run and from a journal another version of the program left, the models a job fixes, loads and records with, and a journal with speakers that keeps one numbering of its turns, within the [model bounds](quint/README.md). The same entry checks that every mutation still finds its anchor. |

## Verification pipeline

`hk.pkl` in the repository root defines the hook stages, with tool versions
pinned in `mise.toml`.

| Stage | Hook | Checks |
| --- | --- | --- |
| Fix | `fix` | `cargo fmt --all` and `taplo fmt` |
| Commit and check | `check`, `pre-commit` | `cargo fmt`, `taplo fmt`, `gitleaks` (whole-tree dir scan on `check`, staged scan on `pre-commit`), `cargo clippy`, `cargo nextest --profile fast --lib`, `cargo shear`, `quint typecheck` |
| Push | `pre-push` | Format checks, Clippy, full `cargo nextest --lib`, Miri, Quint tests + anchor checks, Lean axiom audit, `cargo deny`, Linux Kani, Verus |
| Formal | `ci-formal` / `HK_PROFILE=formal` | Lean axiom audit (`--all`), Linux Kani, Miri, Quint full suite, `cargo shear`, `cargo deny` |

### Escalation ladder

Use the smallest tool that proves the property. Kani checks bounded,
executable Rust properties, Quint checks bounded protocol state machines, Verus
covers inductive invariants over unbounded Rust inputs when needed, and Lean 4
is reserved for unbounded arithmetic (`TickRounding.lean`) and unbounded
induction (`Recovery.lean`) that Kani and Quint cannot cover. Model selection
and diarization are verified by Quint, Kani, and Rust tests. Each Lean module
is compiled with warnings treated as errors and audited with
`Lean.collectAxioms`. `verification/lean/check_axioms.py` rejects forbidden
constructs (`debug.skipKernelTC`, `extern`, `implemented_by`, `unsafe`, `#exit`)
after comment stripping and rejects any axiom outside `propext`,
`Classical.choice`, and `Quot.sound`.

The `repo_lint` job in `ci.yml` runs TOML formatting, `cargo shear`,
`cargo deny check`, `hk validate`, and a secret scan (`gitleaks git --redact
--verbose --no-banner` followed by `hk check --all --step gitleaks --safe`, the
same whole-tree dir scan as `check`) on pull requests and pushes.

## Recovery model

`lean/Recovery.lean` models an arbitrary finite list of regions (`Region` carries
a `Boundary` and its ASR text, including a whitespace-only result) and any
finite sequence of transitions in `Reachable`. `trimBlank` uses the 25 Unicode
`White_Space` characters of Rust `str::trim`, including U+3000 and excluding
U+200B, and `renderedLine` maps each CR and LF to one space as `render_stage`
does. The model's input regions are the detector's regions after `Pass::emit`
has clamped each span to `pushed`; `detected` keeps those that pass
`Boundary::Valid` (`start < stop && stop <= pushed`), matching `Pass::emit`
skipping spans that are empty after clamping before the journal sees them. A
write is `recognize` (append a record, blank or not) followed by `commit` (its
`sync_all`). A crash either keeps a complete unsynced frame (`crashComplete`)
or cuts the tail to the synced prefix (`crashTorn`); `reopen` clears a torn tail
and restarts replay from the first region. `replay` consumes a record only when
its boundary equals the re-detected region's boundary and does not increment
the ASR call counter. The terminal transitions (`TerminalStep`) all require
every recorded frame to be consumed (`cursor = records.length`): `finish` writes
or checks the ending count after at least one rendered line, `publish` writes
the non-blank lines, and `discard` is the `NoSpeech` path for records that
render no line: it removes the journal and leaves the output absent. Surplus
records therefore reject every terminal transition.

`Inv` is preserved by every `Step`, so `reachable_inv` holds for any finite
number of crashes and restarts. `Reachable` fixes its start at `initialState`,
so `Chain` names a finite chain of transitions with both ends explicit and
`reachable_iff_chain` shows it agrees with `Reachable` at `initialState`.
`StopsWithoutFinishing s t` holds when a step stops the process without
changing the output or discarding the journal, which is what both crashes do
(`crashComplete_stops_without_finishing`, `crashTorn_stops_without_finishing`),
and `LiveStep` is a `Step` that does not stop without finishing. `Finished`
names the two terminal outcomes, publication of a non-empty transcript or
`NoSpeech` with an empty transcript and a discarded journal. The audited
theorems are:

| Theorem | Property |
| --- | --- |
| `records_are_prefix` | The records on disk are always a prefix of the uninterrupted run's records, blanks included; the invariant's `synced_le_records` and `opened_le_synced` also keep the synced prefix through a torn crash. |
| `replay_skips_recognition` | `replayed = min cursor opened` and `asr = cursor - replayed`: replay consumes the committed prefix and never calls the ASR for it. |
| `asr_calls_only_for_uncommitted` | ASR calls equal the regions taken beyond the committed prefix. |
| `completion_replay_count` | On completion, `replayed = opened` and `asr = regions.length - opened`. |
| `completed_records_are_continuous` | A completed live run's records equal the uninterrupted records, blanks included. |
| `ending_counts_lines` | The ending stores the reference transcript's line count, not the record count. |
| `completed_transcript_matches_continuous` | The published transcript equals the uninterrupted run's transcript. |
| `reachable_iff_chain` | `Reachable regions t` iff `Chain (Step regions) initialState t`, so a path from a named state states the same reachability with its start made explicit. |
| `surplus_records_reject_terminal` | When recorded frames outnumber the cursor (`cursor < records.length`), no terminal `TerminalStep` (`finish`, `discard`, `publish`) can fire, because each requires `cursor = records.length`. |
| `recovery_completes` | From any reachable state `s` there exists a finite `Chain (LiveStep regions) s t` of steps to `Finished regions t`: a published non-empty transcript, or `NoSpeech` with the journal discarded. Every step on that path keeps the process running or finishes without a crash. `progressMeasure` decreases on the commit, replay and recognition steps the proof chooses; the theorem asserts existence of a completion path, not that every enabled step decreases the measure or terminates. |
| `recovery_publishes_nonempty` | If the uninterrupted transcript is non-empty, every reachable state has a crash-free path to publication. |
| `recovery_discards_no_speech` | If the uninterrupted transcript is empty, every reachable state has a crash-free path to `NoSpeech` with the journal discarded and no output. |
| `all_blank_regions_discard_not_publish` | When every region trims blank, the run discards the journal and publishes nothing. |
| `all_blank_reachable_output_none` | When every region trims blank, every reachable state has `output = none`, from `Inv.output_sound` and the empty transcript; no output is published at any point. |
| `zero_interval_regions_are_skipped` | Every zero-interval detection is dropped before the journal. |
| `zero_interval_regions_discard_not_publish` | When every detection has a zero interval, the run has no records and completes as `NoSpeech` with the journal discarded. |
| `replay_impossible_of_mismatch` | If the stored record lookup and the detected region lookup at `cursor` have different boundaries, no actual `Step` has the shape of `Step.replay`: the replay constructor cannot fire in a mismatch state. |
| `rust_whitespace_and_line_breaks` | `isWhiteSpace '\u200B' = false`, `trimBlank` treats U+3000 and other Unicode `White_Space` characters as blank and U+200B as non-blank; CR and LF each become one space. |
| `zero_interval_is_dropped_and_blank_renders_no_lines` | A concrete zero-interval detection fails `Boundary.Valid`, is dropped by `detected`, and leaves only blank full-width text, which renders no lines, in the mixed example. |
| `all_blank_and_zero_interval_discard_not_publish` | Full-width blank text plus a zero-interval speech detection completes as `NoSpeech` with the journal discarded, not as publication. |
| `chain_liveStep_is_step` | A `LiveStep` chain is a chain of `Step`s. |
| `crash_not_liveStep` | Neither `crashComplete` nor `crashTorn` ends a `LiveStep`, because both stop without finishing (`crashComplete_stops_without_finishing`, `crashTorn_stops_without_finishing`), so a `LiveStep` chain contains no crash. |
| `whitespace_is_recorded_but_not_rendered` | A concrete whitespace-only region is kept as a record, omitted from the transcript, and CR/LF in a text result become spaces. |

`referenceLines` is written separately from `renderRecords`, so a regression in
`renderRecords` cannot move both sides of the transcript comparison at once.

The Lean model assumes the same regions and boundaries are detected again and
each region's ASR answer is fixed; the identity hash pins the input, both
models, the DLL and the thread count, and the boundary comparison plus
`Boundary::decode` reject a stale or malformed record. It also assumes
`File::sync_all` leaves the last unsynced frame whole or removes it as a torn
tail, that frames below a synced one do not reorder, and that a crash does not
land inside the ending frame's own write or between publishing the stage and
`discard`/`settle`. It does not model frame bytes, checksums, the nonce, the
stage file or directory syncs; the Rust tests truncate a frame at every offset,
corrupt its last byte and kill real processes, and `journal.qnt` covers
publication, settle and refusals. `Boundary::Valid` in the Lean file states the
same `start < stop && stop <= pushed` condition that the Kani harness
`decoded_region_is_nonempty_and_already_read` checks for `Boundary::decode`, and
`detected` uses it to model `Pass::emit` skipping empty spans.

## Choosing a model

The Kani harnesses in `crates/umayado-models/src/lib.rs` and the unit test
`the_decisions_keep_their_promises_for_every_three_models` in
`crates/umayado-models/src/models_tests.rs` share `promises::of_best_fit` and
`promises::of_one_content`. They check `best_fit` for three files,
`one_content` for three candidates when any candidate cannot be read, and
tensor bounds in `crates/umayado-models/src/gguf.rs`. A hashless choice must
point to a readable candidate even when all three candidates have the same read
result.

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
`Catalog::scan` are outside the Kani and Quint models. No check here reads the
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

Run these commands from the repository root. CI runs each one in a separate Linux job.

| Check | Command | Coverage |
| --- | --- | --- |
| actionlint 1.7.12 | `actionlint -no-color` | Workflow syntax, expressions, job dependencies, and shell scripts when ShellCheck is installed. |
| pinact 5.0.2 | `pinact run --check --verify-comment` | Checks action commit pins and their version comments. |
| zizmor 1.33.1 | `uvx zizmor@1.33.1 --no-progress --persona=regular .` | Audits workflow permissions, credentials, action references, and other security risks. |

## Capturing MIR with Anneal

The `anneal` job compiles `crates/umayado-core/src/lib.rs` as a standalone library and checks that Anneal 0.2.0-alpha.18 can translate `SamplePos::new` into its model of Rust's mid-level intermediate representation (MIR). This checks compatibility with the capture driver. Proving a behavioral property would also require a Lean specification and proof.

To reproduce the job on x86-64 Linux with glibc, `zstd`, and `jq`, run the following from the repository root. The driver requires a fresh output directory.

```sh
set -eu
work=$(mktemp -d)
curl -fsSL -o "$work/toolchain.tar.zst" https://github.com/google/anneal/releases/download/anneal-toolchain-f0489d845663-6f5c841a7b2cddad/anneal-toolchain-linux-x86_64.tar.zst
echo "6f5c841a7b2cddada1d3663f88cf8001212da41b31d082b90ed6f9f8881e63b7  $work/toolchain.tar.zst" | sha256sum -c -
tar --zstd -xf "$work/toolchain.tar.zst" -C "$work"
sh verification/anneal/capture.sh "$work" "$work/capture"
```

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
- When `arrive`, `note_lost` or `drain` changes, update the corresponding Quint transitions and replay the same events in `quint_loss_traces`. Compare output length, damage count and the first damage position. The models and Rust are maintained separately.
- When a record, the ending frame, `render_stage`, `settle`, the `NoSpeech` refusal or `transcribe`'s output checks change, update `journal.qnt`, `journal_faults.py`, `quint_journal_recovery_traces` and `lean/Recovery.lean`. The journal model assumes the ASR gives the same text for the same audio, which the identity hash pins, and treats one record as one step. Keep `renderRecords` compared with the separately written `referenceLines`, keep `trimBlank` on the Rust Unicode `White_Space` set (U+200B is not whitespace) and `renderedLine` on CR/LF replacement, keep `detected` aligned with `Pass::emit` clamping each span to `pushed` and skipping the empty results (the Lean input regions are already clamped), keep `Boundary::Valid` aligned with the Kani check on `Boundary::decode`, keep `TerminalStep` requiring `cursor = records.length`, and keep the `NoSpeech` discard flags on the state before the discard clears the journal.
- When `Catalog::pin`, `best_fit`, `one_content`, or the order of fixing, loading and opening the journal in `transcribe` changes, update `quint/models.qnt` and `models_faults.py`. Kani and the unit test `the_decisions_keep_their_promises_for_every_three_models` share their assertions, so one edit changes both.
- When speaker ranking, numbering, or turn persistence in `crates/umayado/src/speakers.rs` or `crates/umayado/src/resume.rs` changes, update `quint/diarization.qnt`, `diarization_faults.py`, Kani checks, and the speaker test suites.

## Checking that failures are detected

Use a disposable copy for checks 1 to 3 and 7. Run each original command successfully before changing the copy.

1. In `next_start`, replace `pts.saturating_add(length)` with `pts + length`. Kani should report addition overflow in `the_clock_never_moves_backwards`.
2. In `nearestTick`, replace `(n + p / 2) / p` with `n / p`. Lean should reject `roundedTicks_error`.
3. In `lean/Recovery.lean`'s `renderRecords`, replace `if trimBlank r.text then renderRecords rs` with `if false then renderRecords rs`. Lean should reject `renderRecords_continuousRecords`, because `referenceLines` still omits the blank record. Restore it; then add `asr := s.asr + 1` to `Step.replay`'s result and Lean should reject `step_preserves_inv`'s `asr_eq`. Restore it. Then replace the chain's start `s` with `initialState` in `live_completion_aux`'s conclusion: Lean should reject the proof, which builds the chain from `s`. Restore it. Then delete the `(hmatch : rec.boundary = reg.boundary)` premise from `Step.replay`: Lean should reject `replay_impossible_of_mismatch`, which needs the equality to exclude a mismatched replay. Restore it. Then delete the `(hcursor : s.cursor = s.records.length)` premise from `TerminalStep.discard`: Lean should reject `surplus_records_reject_terminal`, which needs that equality to exclude a terminal step when records are surplus. Restore it. Then add `'\u200B'` to `isWhiteSpace`'s character list: Lean should reject `rust_whitespace_and_line_breaks`, which pins U+200B as non-whitespace. Restore it.
4. After the Quint job, run `python verification/quint/faults.py`. Each of the five mutations must violate its expected invariant within four transitions.
5. Run `python verification/quint/journal_faults.py`. Each of the 17 journal mutations must violate its named invariant within its step bound. CI runs both scripts with `--check-anchors` to check that each mutation still matches the model.
6. Run `python verification/quint/models_faults.py`. Each of the eight mutations must violate its named invariant within its step bound.
7. In `crates/umayado-models/src/lib.rs`'s `best_fit`, try `Fit::Short` before `Fit::Whole`. Kani and the unit test named above should fail.
