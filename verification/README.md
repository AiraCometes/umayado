# Checking the B1 audio clock

Run the commands from the repository root. CI runs each verifier in a separate job.

| Check | Command | Coverage |
| --- | --- | --- |
| Rust | `cargo test --lib` | Exercises the actual conversions and replays the five Quint traces. |
| Kani 0.68.0 on Linux | `cargo kani -Z stubbing` | Checks sample ranges in `src/core.rs` and the clock and gap policy in `src/timeline.rs`. |
| Lean 4.34.1 with elan | `(cd verification/lean && lean -DwarningAsError=true TickRounding.lean)` | Checks the integer model of `frames_to_ticks`, including the u128 intermediates and i64 saturation. |
| Quint | `sh verification/quint/verify.sh` | Checks loss reporting and silence accounting within the [model bounds](quint/README.md). |

## Keeping the models aligned

- When `frames_to_ticks` changes, compare the Rust expression with `nearestTick` and `framesToTicks` in `lean/TickRounding.lean`. The half-tick bound applies before saturation. The Rust test `a_frame_length_is_rounded_to_the_nearest_tick` checks every frame count from 0 through 2,000,000 for 12 time-base and rate pairs. The bound alone permits either direction at a tie.
- Kani substitutes a nonnegative length for `frames_to_ticks` in the clock monotonicity check. Two gap checks substitute an arbitrary sample count for `ticks_to_samples`. Review the stubs if either conversion changes its range.
- When `arrive`, `note_lost` or `drain` changes, update the corresponding Quint transitions and replay the same events in `quint_loss_traces`. Compare output length, damage count and the first damage position. The models and Rust are maintained separately.

## Checking that failures are detected

Use a disposable copy for the first two checks. Run each original command successfully before changing the copy.

1. In `next_start`, replace `pts.saturating_add(length)` with `pts + length`. Kani should report addition overflow in `the_clock_never_moves_backwards`.
2. In `nearestTick`, replace `(n + p / 2) / p` with `n / p`. Lean should reject `roundedTicks_error`.
3. After the Quint job, run `python verification/quint/faults.py`. Each of the five mutations must violate its expected invariant within four transitions.
