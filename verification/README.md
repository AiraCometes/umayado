# Checking the audio clock and the recovery journal

Run the commands from the repository root. CI runs each verifier in a separate job.

| Check | Command | Coverage |
| --- | --- | --- |
| Rust | `cargo test --lib` | Exercises the actual conversions and replays the five Quint traces. |
| Kani 0.68.0 on Linux | `cargo kani -Z stubbing` | Checks sample ranges in `src/core.rs`, the clock and gap policy in `src/timeline.rs`, and `Boundary::decode` in `src/resume.rs`: a decoded boundary is accepted exactly when `start < end && end <= pushed`, preserving the ordinal, span, pushed sample count and audio hash. |
| Lean 4.34.1 with elan | `(cd verification/lean && lean -DwarningAsError=true TickRounding.lean && lean -DwarningAsError=true Recovery.lean)` | Checks the integer model of `frames_to_ticks`, including the u128 intermediates and i64 saturation, and proves the recovery model below. |
| Quint | `sh verification/quint/verify.sh` | Checks loss reporting and silence accounting in the timeline model, and the journal's durable prefix, replay without the ASR, publication, settle and refusals, within the [model bounds](quint/README.md). |


## Recovery model

`lean/Recovery.lean` models an arbitrary finite list of regions (`Region` carries
a `Boundary` and its ASR text, including a whitespace-only result) and any
finite sequence of transitions in `Reachable`. A write is `recognize` (append a
record, blank or not) followed by `commit` (its `sync_all`). A crash either
keeps a complete unsynced frame (`crashComplete`) or cuts the tail to the
synced prefix (`crashTorn`); `reopen` clears a torn tail and restarts replay
from the first region. `replay` consumes a record only when its boundary equals
the re-detected region's boundary and does not increment the ASR call counter.
`finish` writes or checks the ending count and `publish` writes the rendered
non-blank lines.

`Inv` is preserved by every `Step`, so `reachable_inv` holds for any finite
number of crashes and restarts. `Reachable` fixes its start at `initialState`,
so `Chain` names a finite chain of transitions with both ends explicit and
`reachable_iff_chain` shows it agrees with `Reachable` at `initialState`.
`Stalls s t` holds when a step stops the process with the output untouched,
which is what both crashes do (`crashComplete_stalls`, `crashTorn_stalls`), and
`LiveStep` is a `Step` that does not stall. The audited theorems are:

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
| `recovery_completes` | From any reachable state `s` a finite `Chain (LiveStep regions) s t` of steps leads to a state that publishes the uninterrupted transcript; every step on that path keeps the process running or publishes, so the run needs no second crash. `progressMeasure` decreases on each commit, replay and recognition in the proof. |
| `chain_liveStep_is_step` | A `LiveStep` chain is a chain of `Step`s. |
| `crash_not_liveStep` | Neither `crashComplete` nor `crashTorn` ends a `LiveStep`, because both stall (`crashComplete_stalls`, `crashTorn_stalls`), so a `LiveStep` chain contains no crash. |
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
`decoded_region_is_nonempty_and_already_read` checks for `Boundary::decode`.

## Checking the workflows

Run these commands from the repository root. CI runs each one in a separate Linux job.

| Check | Command | Coverage |
| --- | --- | --- |
| actionlint 1.7.12 | `actionlint -no-color` | Workflow syntax, expressions, job dependencies, and shell scripts when ShellCheck is installed. |
| pinact 5.0.2 | `pinact run --check --verify-comment` | Checks action commit pins and their version comments. |
| zizmor 1.33.1 | `uvx zizmor@1.33.1 --no-progress --persona=regular .` | Audits workflow permissions, credentials, action references, and other security risks. |

## Capturing MIR with Anneal

The `anneal` job compiles `src/core.rs` as a standalone library and checks that Anneal 0.2.0-alpha.18 can translate `SamplePos::new` into its model of Rust's mid-level intermediate representation (MIR). This checks compatibility with the capture driver. Proving a behavioral property would also require a Lean specification and proof.

To reproduce the job on x86-64 Linux with glibc, `zstd`, and `jq`, run the following from the repository root. The driver requires a fresh output directory.

```sh
set -eu
work=$(mktemp -d)
curl -fsSL -o "$work/toolchain.tar.zst" https://github.com/google/anneal/releases/download/anneal-toolchain-f0489d845663-6f5c841a7b2cddad/anneal-toolchain-linux-x86_64.tar.zst
echo "6f5c841a7b2cddada1d3663f88cf8001212da41b31d082b90ed6f9f8881e63b7  $work/toolchain.tar.zst" | sha256sum -c -
tar --zstd -xf "$work/toolchain.tar.zst" -C "$work"
sh verification/anneal/capture.sh "$work" "$work/capture"
```

## Keeping the models aligned

- When `frames_to_ticks` changes, compare the Rust expression with `nearestTick` and `framesToTicks` in `lean/TickRounding.lean`. The half-tick bound applies before saturation. The Rust test `a_frame_length_is_rounded_to_the_nearest_tick` checks every frame count from 0 through 2,000,000 for 12 time-base and rate pairs. The bound alone permits either direction at a tie.
- Kani substitutes a nonnegative length for `frames_to_ticks` in the clock monotonicity check. Two gap checks substitute an arbitrary sample count for `ticks_to_samples`. Review the stubs if either conversion changes its range.
- When `arrive`, `note_lost` or `drain` changes, update the corresponding Quint transitions and replay the same events in `quint_loss_traces`. Compare output length, damage count and the first damage position. The models and Rust are maintained separately.
- When a record, the ending frame, `render_stage`, `settle` or `transcribe`'s output checks change, update `journal.qnt`, `journal_faults.py` and `lean/Recovery.lean`. The journal model assumes the ASR gives the same text for the same audio, which the identity hash pins, and treats one record as one step. Keep `renderRecords` compared with the separately written `referenceLines`, and keep `Boundary::Valid` aligned with the Kani check on `Boundary::decode`.

## Checking that failures are detected

Use a disposable copy for the first three checks. Run each original command successfully before changing the copy.

1. In `next_start`, replace `pts.saturating_add(length)` with `pts + length`. Kani should report addition overflow in `the_clock_never_moves_backwards`.
2. In `nearestTick`, replace `(n + p / 2) / p` with `n / p`. Lean should reject `roundedTicks_error`.
3. In `lean/Recovery.lean`'s `renderRecords`, replace `if trimBlank r.text then renderRecords rs` with `if false then renderRecords rs`. Lean should reject `renderRecords_continuousRecords`, because `referenceLines` still omits the blank record. Restore it; then add `asr := s.asr + 1` to `Step.replay`'s result and Lean should reject `step_preserves_inv`'s `asr_eq`. Restore it. Then replace the chain's start `s` with `initialState` in `live_completion_aux`'s conclusion: Lean should reject the proof, which builds the chain from `s`. Restore it.
4. After the Quint job, run `python verification/quint/faults.py`. Each of the five mutations must violate its expected invariant within four transitions.
5. Run `python verification/quint/journal_faults.py`. Each of the eight journal mutations must be caught by the invariant it names within its step bound.
