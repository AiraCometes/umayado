---
name: verify-formal-umayado
description: Choose, run, and maintain umayado's full verification stack — Rust real-code state-machine proptests/exhaustive BFS, Miri, Kani (40 bounded Rust proofs + assume/stub vacuity audit), cargo-fuzz (7 targets), cargo-mutants (27 modules), Quint + Apalache (2 crash/TOCTOU models via package.json scripts), and Lean 4 (2 unbounded proofs checked directly with `lean -DwarningAsError=true`). Use whenever changing session storage or TXT export protection, vocabulary snapshots or keyword alignment, suspicious-row review scoring or its review sidecar, job scheduling, edit history, audio timeline, GGUF/model selection, speaker diarization, recognition journal, worker protocol, or unsafe code.
---

# Formally verify umayado

Pick the **smallest, fastest verifier directly on the real Rust code** that can
prove the property. Keep separate-language models (Quint, Lean 4) strictly for
questions that Rust tests, Miri, and Kani cannot answer, and invoke every tool
directly via its standard CLI (`cargo`, `lean`, `npm --prefix verification/quint`)
with **no custom wrapper scripts or verification harnesses**.

## 1. Escalation ladder (tool choice)

1. **Rust real-code state machines (`proptest` / exhaustive BFS) — default first choice.**
   Zero model-code gap, fast on Windows and Linux, human-readable, and directly
   strengthens `cargo-mutants` coverage. Use for state machines over real Rust
   types or real `TempDir` I/O (`timeline.rs`, `jobs_tests.rs`, `edit_tests.rs`,
   `review_tests.rs`, `umayado-sessions/src/tests.rs`, `resume_speakers_tests.rs`,
   `models_tests.rs`).
2. **Miri (`cargo +nightly miri test --workspace --lib`).**
   Undefined behaviour and allowed `unsafe` in pure workspace crates. Does not
   cover OS/C FFI (`crates/umayado-decode/src/lib.rs` MediaFoundation COM,
   `crates/umayado-engine/src/lib.rs` `speech.dll` FFI) or filesystem tests
   (`crates/umayado-sessions/src/tests.rs` is `#![cfg(not(miri))]`).
3. **Kani 0.68.0 (`cargo kani --workspace -Z stubbing`, Linux CI — 40 harnesses).**
   Full-domain bit, integer, decoder, cursor, span, and shortcut invariants
   directly on Rust code. On Windows, list harnesses with `mise run kani`. Linux
   CI runs Cargo Kani after `cargo-kani setup`. Always audit `kani::assume` and
   `#[kani::stub]` for vacuity (see Section 4).
4. **Fuzzing (`cargo-fuzz`, Linux CI, 7 targets) & Mutation testing (`cargo-mutants`, 27 modules).**
   Arbitrary-byte parser resilience and real-code test-suite strength.
5. **Quint 0.35.0 + Apalache 0.62.4 (2 models only: `journal.qnt`, `models.qnt`).**
   Shines most **before implementation** when designing a tricky protocol
   (crash/torn-frame boundaries, OS-level TOCTOU) where fixing a design bug in
   100 lines of spec beats rewriting code. After implementation, prefer real-code
   Rust state machines unless abstract crash/TOCTOU exploration is strictly
   needed. Always optimize stock Quint runs (see Section 5).
6. **Lean 4.37.1 (2 modules only: `TickRounding.lean`, `Recovery.lean`).**
   Reserved strictly for heavy **unbounded** proofs that neither Kani nor Quint
   can prove (full `u128` rounding + saturation; inductive recovery over
   arbitrary region counts). Do not add Lean proofs for properties already
   covered cleanly by Kani or Rust `proptest`.

## 2. Did your change touch verified code?

Use the source commit for the check you are running. For a combined audit,
start at the oldest applicable revision so that pending checks retain their diff.

| Check | Source revision |
| --- | --- |
| Native Rust library tests, Miri, Quint with Apalache, both Lean proofs | `27992d47d4f1ea270fa961173dfdc64f678d4010` |
| Kani CI (40 existing harnesses) and fuzz type checking (7 targets) | `27992d47d4f1ea270fa961173dfdc64f678d4010` |
| Kani fault injection, Linux fuzz execution and mutation testing (previous baseline) | `1976222f13276feab37f21d01b6fe35fbccd43db` |

The previous baseline is a starting point for open checks. It recorded only a
fuzz compile check. The existing Kani proofs cover neither vocabulary wire
encoding nor glossary cache invalidation. Include test files and callers when
tracing a moved check.

```sh
git diff --stat 1976222f13276feab37f21d01b6fe35fbccd43db -- crates verification fuzz .cargo/mutants.toml mise.toml hk.pkl .github/workflows Cargo.toml Cargo.lock rust-toolchain.toml
```

## 3. Coverage map & commands

### A. Real-code Rust state machines & exhaustive tests (run locally on every change)

| Area | Covered code & test | Promise (plain words) | Harm if broken | Command |
| --- | --- | --- | --- | --- |
| Session persistence & TXT external-edit protection | `crates/umayado-sessions/src/lib.rs` (`open`, `save_edits`, `export_txt`, `mark_cancelled`, `delete`, `apply_published`) via `tests::session_export_state_machine_protects_external_txt_and_recovers_cleanly` | Across arbitrary sequences of edits, damaged `edits`, external TXT writes/deletes, auto/manual/overwrite/SaveAs exports, journal locks, cancel markers, deletes, and restarts: externally owned TXT bytes are never silently overwritten, recordings stay intact, damaged `edits` are quarantined before overwrite, `txt_stale == false` implies consistent hash/content, locked journals block delete, and cancelled sessions vanish on restart. | Silent overwrite of a user's externally edited TXT, lost damaged backups, or zombie cancelled sessions. | `cargo nextest run -p umayado-sessions --lib session_export_state_machine` (~2 s) |
| Vocabulary, snapshots and glossary | `crates/umayado-ui-model/src/{vocabulary,setup,session,protocol,review}.rs` and their tests | Validate terms and readings, round-trip the frozen list through saved sessions and worker jobs, and compare cached suggestions with a fresh scan after edits, undo, deletion and dictionary changes. Reject stale fixes. | A resumed job uses different terms or an obsolete suggestion overwrites an edit. | `cargo nextest run -p umayado-ui-model --lib vocabulary glossary review session protocol setup` |
| Vocabulary storage | `crates/umayado-sessions/src/lib.rs` via `tests.rs` | Save atomically, preserve damaged data, merge independent changes and report conflicting edits. | A concurrent save silently loses a term. | `cargo nextest run -p umayado-sessions --lib vocabulary_` |
| Keyword recognition and recovery | `crates/umayado/src/{pipeline,resume}.rs` | Preserve exact term identity on resume, align only to observed spans, keep sentence boundaries for speaker assignment and fall back to untimed output when alignment exceeds its limits. | Incorrect replay, highlighting or speaker labels. | `cargo nextest run -p umayado --lib b9_tests resume` |
| Suspicious-row review queue & decisions | `crates/umayado-ui-model/src/review.rs` via `review_tests.rs` (`proptest` state machine + unit tests) | Scores and suspect reasons stay consistent, including post-edit suspect-word rates computed from the current row text (`reasons_for`) and non-empty zero-said/zero-hull reasons, place/suppression matching never resurfaces cleared decisions, QuickFixes reject stale rows, queue navigation/ruler/budget/filter-hidden/decision encoding round-trip, and baseline states stay correct across edits. | Wrong rows flagged, lost decisions, misleading reasons, or a QuickFix overwriting a changed row. | `cargo nextest run -p umayado-ui-model --lib review` |
| Review sidecar damage quarantine & locked updates | `crates/umayado-sessions/src/lib.rs` (`load_review`, `save_review`, `update_review`) via `tests::review_sidecar_state_machine_quarantines_damage_and_never_touches_session_files` plus `update_review_*` unit tests | Across arbitrary save/update/corrupt/flip/restart sequences (including alternating two library handles), damaged `review` bytes are quarantined as `review.damaged-<n>` before overwrite, `update_review` read-modify-writes under `record.lock` into the latest disk marks and keeps readable partial-damage marks, clean decisions round-trip, and `record`, `edits`, `.txt`, journal, and recording stay byte-identical. | Lost damaged review bytes, stale-handle updates dropping each other's decisions, or collateral damage to session files. | `cargo nextest run -p umayado-sessions --lib review_sidecar_state_machine` |
| Speaker diarization numbering, late turns, swaps & crash resume | `crates/umayado-journal/src/lib.rs`, `crates/umayado/src/resume.rs`, `crates/umayado-core/src/speakers.rs` via `resume::speakers_tests::exhaustive_diarization_numbering_late_turns_swaps_and_crash_resume` | All 32 combinations of 3-utterance speaker assignments, early/late turn settlement, and swapped model IDs produce appearance-order labels, refuse swapped re-runs after mid-journal cuts, and never re-run ASR on saved regions. | Speakers swap mid-transcript or ASR re-runs on saved regions. | `cargo nextest run -p umayado --lib exhaustive_diarization` (~5 s) |
| Multi-job queue & scheduler | `crates/umayado-ui-model/src/jobs.rs` via `jobs_tests.rs` (exhaustive world model + randomized + `proptest`) | Concurrency limit `1..=8`, no duplicate running sessions, queue reorder, take-out undo, hold after reopen/save failure, and cancel/crash slot release. | Duplicate workers corrupting one session or stalled queues. | `cargo nextest run -p umayado-ui-model --lib jobs` |
| Edit history & transcript replay | `crates/umayado-ui-model/src/edit.rs` via `edit_tests.rs` (`proptest` + unit tests) | `SetRowSpan` never reorders rows, `EditHistory` round-trips strictly/leniently, decoded edits render one line per row, timestamp/span bounds hold. | Timestamp edits scramble transcript/TXT order or corrupt `edits`. | `cargo nextest run -p umayado-ui-model --lib edit` |
| Audio timeline clock | `crates/umayado-decode/src/timeline.rs` (`proptest` state machine vs independent oracle + exhaustive 6-packet test) | Clock monotonicity, silence padding, and lost-stretch accounting across 1 kHz / 16 kHz / 48 kHz / 44.1 kHz clocks. | Audio drift or corrupted timestamps. | `cargo nextest run -p umayado-decode --lib timeline` |
| Model selection | `crates/umayado-models/src/lib.rs` via `models_tests.rs` (exhaustive 216 model + 320 content cases) | `best_fit` and `one_content` always pick a readable candidate matching the task/name/hash rules. | Wrong model loaded or unreadable candidate picked silently. | `cargo nextest run -p umayado-models --lib` |

### B. Miri, Kani, Fuzzing & Mutants

| Verifier | Scope | Command | Notes |
| --- | --- | --- | --- |
| **Miri** | Workspace pure library tests (`umayado-core`, `umayado-ui-model`, `umayado-models`, `umayado-journal`, `umayado-engine`, non-FFI `umayado-decode` / `umayado`) | `cargo +nightly miri test --workspace --lib` | Skips `#![cfg(not(miri))]` OS/FS tests and native FFI (`speech.dll`, Windows COM). The separate GUI crate and integration tests are outside this command. Run native tests too. The cache overflow fixture uses 9 rows at capacity 8 under Miri and 4,097 at 4,096 natively. Only the test injects the smaller capacity. |
| **Kani 0.68.0** | 40 `#[kani::proof]` harnesses across `umayado-core` (7), `umayado-decode/timeline.rs` (5), `umayado-models/gguf.rs` (1), `umayado-journal/src/lib.rs` (3), `umayado-ui-model` (24: `edit.rs` 5, `eta.rs` 3, `protocol.rs` 3, `projection.rs` 2, `review.rs` 5, `shortcuts.rs` 2, `theme.rs` 1, `jobs.rs` 1, `listen.rs` 1, `settings.rs` 1) | Linux CI: `cargo kani --workspace -Z stubbing`<br>Windows inventory: `mise run kani` | Check vacuity of every `kani::assume` / `#[kani::stub]` whenever touching those functions (Section 4). |
| **cargo-fuzz** | 7 libFuzzer targets in `fuzz/fuzz_targets/`: `saved_session`, `queue_file`, `settings_file`, `worker_messages`, `recognition_journal`, `edits_file`, `review_file` | Linux post-merge: read the `host:` triple from `rustc +nightly -vV`, then run `cargo +nightly fuzz run --target <host-triple> <target> -- -max_total_time=30` for each target (120 seconds weekly) | Asserts no panic on arbitrary bytes and round-trip invariants where defined. |
| **cargo-mutants** | 27 pure/storage modules in `.cargo/mutants.toml` | Single file: `cargo mutants --no-config -f crates/umayado-sessions/src/lib.rs -- --lib`<br>Configured suite: `cargo mutants --workspace` | Preview with `--list`. The configured file globs take precedence over `-f`. A single-file run also omits the configured exclusions. |

On Windows, run `cargo +nightly fuzz check` to type-check all targets.
Building the fuzz executables also requires the ASan runtime. Check the
post-merge or weekly Linux job for actual execution.

For surviving mutations, rerun without a test-name filter before classifying
the gap. Check concurrent vocabulary merges, the 500/501-term limit in
`Session::decode` and exclusion of provisional rows from glossary diagnostics.

For vocabulary changes, include valid saved records and framed
`HostCommand::Start` messages carrying a nonempty `JobSpec.vocabulary` in
the `saved_session` and `worker_messages` corpora. Both targets check
round trips after a successful decode. Run the native vocabulary tests for
standalone term parsing. The mutation allowlist includes session, setup,
protocol and review code but excludes `vocabulary.rs` and `pipeline.rs`.

### C. Quint + Apalache (2 abstract crash/TOCTOU models)

Run directly through `verification/quint/package.json` scripts (one-time install:
`npm --prefix verification/quint ci`):

```sh
npm --prefix verification/quint run <script>
```

| Model | Covered code | Promise | Bounds & `<script>` |
| --- | --- | --- | --- |
| `verification/quint/journal.qnt` | `crates/umayado-journal/src/lib.rs`, `crates/umayado/src/resume.rs`, `app.rs`, `pipeline.rs` | Durable journal prefix, replay without re-running ASR, exact line count, `NoSpeech` discard, refusal of foreign/damaged journals. | 3 regions; `max-steps=10` (`journal-verify-0..3`), `max-steps=6` (`journal-damaged`). |
| `verification/quint/models.qnt` | `crates/umayado-models/src/lib.rs`, `crates/umayado/src/app.rs` | Loads only pinned model contents under external file replacement (TOCTOU) and keeps one model pair per journal. | 2 ASR + 2 VAD, `max-steps=10` (`models`, uses `apalache-invariant-after.json`). |

Use the Node and Java versions in `mise.toml`. Run
`npm --prefix verification/quint run tests` for the Rust evaluator alone
(20,000 samples per model, up to 16 steps). Run
`npm --prefix verification/quint run all` to include Apalache. This runs the
full journal initializer at depth 10, damaged recovery at 6 and model choice
at 10. The four `journal-verify-*` scripts partition the first check.

The journal counts recognition per region. Keyword recognition may make a
second call for timings before committing a region. Check that replay skips
committed regions. The model abstracts identity matching as `identityOk`.
For the exact vocabulary bytes in the resume key, run
`cargo nextest run -p umayado --lib mixes_only_nonempty_canonical_vocabulary`.

### D. Lean 4.37.1 (2 unbounded proofs)

```sh
lean -DwarningAsError=true verification/lean/TickRounding.lean
lean -DwarningAsError=true verification/lean/Recovery.lean
```

| Module | Covered code | Why Lean 4 is required | Command |
| --- | --- | --- | --- |
| `verification/lean/TickRounding.lean` | `crates/umayado-decode/src/timeline.rs` (`frames_to_ticks`) | Full `u128` arithmetic space (`u64 * u32 / (u32 * u32)`) blows up Kani bit-blasting; proves half-tick error bound and no `u128` wrap before `i64::MAX` saturation. | `lean -DwarningAsError=true verification/lean/TickRounding.lean` |
| `verification/lean/Recovery.lean` | `crates/umayado-journal/src/lib.rs`, `crates/umayado/src/resume.rs`, `app.rs`, `pipeline.rs` | Unbounded induction over arbitrary region counts (beyond `journal.qnt`'s 3-region bound). | `lean -DwarningAsError=true verification/lean/Recovery.lean` |

Both files include built-in `run_cmd` axiom checks (`Lean.collectAxioms`) at the
bottom rejecting any axiom outside `propext`, `Classical.choice`, and
`Quot.sound`; `-DwarningAsError=true` turns `sorry` and warnings into errors.
When adding a new theorem to either file, include it in that file's `run_cmd`
axiom check list.

## 4. Kani `assume` / `stub` vacuity audit

Whenever you edit a file containing `#[kani::proof]`, verify that no `assume`
over-constrains inputs into vacuity and every `#[kani::stub]` over-approximates
the real function's range:

- `crates/umayado-decode/src/timeline.rs:1645,1663-1664,1678,1728`:
  - `#[kani::stub(frames_to_ticks, any_length)]` — replaces `frames_to_ticks` with any nonnegative `i64`; justified by `TickRounding.lean`.
  - `#[kani::stub(ticks_to_samples, any_samples)]` — replaces `ticks_to_samples` with any `u64`; confirm `ticks_to_samples` cannot violate its range assumptions.
  - `kani::assume(stated > 0 && stated <= i64::MAX as u64)` — matches valid container duration domain.
- `crates/umayado-core/src/lib.rs:667`: `kani::assume(start <= end)` — valid `Span` precondition.
- `crates/umayado-core/src/speakers.rs:448-449,465-466`: overlap/covered/sentence bounds (`<= WINDOW_LIMIT`).
- `crates/umayado-models/src/gguf.rs:192`: `kani::assume(shift < 32)` — alignment shift domain.
- `crates/umayado-journal/src/lib.rs:551`: `kani::assume(bit < 32)` — 32-bit header bit-flip index.
- `crates/umayado-ui-model/src/listen.rs:1602-1603`: `target <= 1_000_000`, `offset in -16_000..=16_000` — bounded seek-offset window.
- `crates/umayado-ui-model/src/review.rs` (5 harnesses): zero `kani::assume` and zero `#[kani::stub]`; full-domain `kani::any()` inputs are guarded by `if` conditions and each proof includes `kani::cover!` witnesses so the assertions are not vacuous.

## 5. Optimizing stock Quint runs (when Quint is genuinely needed)

Use Quint primarily **before writing code** to validate tricky protocols, and
apply stock Quint optimizations so runs stay fast:

1. **Always use `--backend=rust` for `quint test` and `quint run`** (built-in
   Rust evaluator) and skip redundant `quint typecheck` invocations (`test` and
   `run` already typecheck).
2. **Make deterministic `run ...Test` traces use `initWith(...)` instead of a
   `nondet` `init`** so `quint test` runs each trace once instead of 10,000
   redundant samples.
3. **Pass `--apalache-config=apalache-invariant-after.json`**
   (`search.invariant.mode=after`) to check invariants once per transition
   disjunction, keep `nondet` localized inside actions, and split large `init`
   domains (`initPart0..3`) for parallel CI jobs.
4. **Split CI verification by matrix job** (already done in `.github/workflows/quint.yml`), and when running multiple Apalache checks locally, reuse a single `apalache-mc` server via Quint's standard `--server-endpoint` flag if needed.
5. **Process large ITF traces in Rust and run MBT suites via `cargo nextest`**
   so trace replay runs in parallel across cores against real Rust code.

## 6. Interpreting failures & updating after intended changes

Never weaken an invariant, loosen a guard, or add `kani::assume` to make a
check pass.

1. **Replay every counterexample against the real Rust code step by step.**
   - If a step cannot happen in the real code → modeling error. Fix the model
     with a file:line citation and rerun.
   - If every step can happen in the real code → real bug. Report the trace in
     plain code terms and the user harm in one sentence, and add a Rust
     regression test before fixing product code.
2. **Prove updated checks can still fail** on a broken variant (via
   `cargo mutants --no-config -f <file>` or a disposable copy outside the repo — never leave
   broken code in the repo).
3. **Advance each sync commit** in Section 2 only once that check passes and
   still catches faults. Keep the earlier baseline for blocked checks. When
   using PR logs, verify that the tested merge tree matches the source revision.

For periodic audits after merges or refactors that skipped this skill, run
`/maintain-formal-verification-skill`.
