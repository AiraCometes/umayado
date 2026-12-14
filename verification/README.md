# Checking the B1 audio clock

Run the commands from the repository root. CI runs each verifier in a separate job.

| Check | Command | Coverage |
| --- | --- | --- |
| Rust | `cargo test --lib` | Exercises the actual conversions and replays the five Quint traces. |
| Kani 0.68.0 on Linux | `cargo kani -Z stubbing` | Checks sample ranges in `src/core.rs` and the clock and gap policy in `src/timeline.rs`. |
| Lean 4.34.1 with elan | `(cd verification/lean && lean -DwarningAsError=true TickRounding.lean)` | Checks the integer model of `frames_to_ticks`, including the u128 intermediates and i64 saturation. |
| Quint | `sh verification/quint/verify.sh` | Checks loss reporting and silence accounting in the timeline model, and the journal's durable prefix, replay without the ASR, publication, settle and refusals, within the [model bounds](quint/README.md). |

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
- When a record, the ending frame, `render_stage`, `settle` or `transcribe`'s output checks change, update `journal.qnt` and `journal_faults.py`. The journal model assumes the ASR gives the same text for the same audio, which the identity hash pins, and treats one record as one step.

## Checking that failures are detected

Use a disposable copy for the first two checks. Run each original command successfully before changing the copy.

1. In `next_start`, replace `pts.saturating_add(length)` with `pts + length`. Kani should report addition overflow in `the_clock_never_moves_backwards`.
2. In `nearestTick`, replace `(n + p / 2) / p` with `n / p`. Lean should reject `roundedTicks_error`.
3. After the Quint job, run `python verification/quint/faults.py`. Each of the five mutations must violate its expected invariant within four transitions.
4. Run `python verification/quint/journal_faults.py`. Each of the eight journal mutations must be caught by the invariant it names within its step bound.
