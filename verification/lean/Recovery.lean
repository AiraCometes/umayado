import Lean

set_option autoImplicit false

/-!
`src/resume.rs` records one sync'd frame per recognised region, including a
region whose ASR text trims to blank, and replays the committed prefix on the
next invocation without calling the ASR. This file models an arbitrary finite
list of regions, commits, and any finite number of crashes and restarts. It
proves that the journal is always a prefix of the uninterrupted run's records,
that replay never runs the ASR for a committed record, and that a completed
recovered run publishes the same lines as a run that was never interrupted.

The model matches the Rust boundary checks and text handling: `trimBlank` uses
the Unicode `White_Space` set of `str::trim` (including U+3000, excluding
U+200B), and `renderedLine` maps each CR and LF to one space as `render_stage`
does. The model's `regions` are the detector's regions after `Pass::emit` has
clamped each span to `pushed`; `detected` drops those whose clamped span is
empty before the journal sees them. A run whose detected regions render to no
lines ends in `NoSpeech`, discards the journal and publishes nothing; a
non-blank run writes the ending and publishes its lines.

The model fixes the ASR answer per region (the identity hash pins the input,
models, DLL and thread count), treats a boundary match as the equality of the
ordinal, span, pushed sample position and audio hash checked by `Journal::text`,
and assumes `File::sync_all` either leaves the last unsynced frame complete or
tears it off. The bit-level `Boundary::decode` check and torn frame bytes are
covered by Kani and the Rust tests; `verification/README.md` records the alignment.
-/

namespace Umayado.Recovery

abbrev Text := List Char

/-- `char::is_whitespace` in Rust: the 25 Unicode `White_Space` characters. -/
def isWhiteSpace (c : Char) : Bool :=
  decide (c ∈ ['\t', '\n', '\u000B', '\u000C', '\r', ' ',
    '\u0085', '\u00A0', '\u1680', '\u2000', '\u2001', '\u2002', '\u2003',
    '\u2004', '\u2005', '\u2006', '\u2007', '\u2008', '\u2009', '\u200A',
    '\u2028', '\u2029', '\u202F', '\u205F', '\u3000'])

/-- `str::trim().is_empty()` in the model: every character is Unicode White_Space. -/
def trimBlank (text : Text) : Bool :=
  text.all isWhiteSpace

/-- The per-character replacement `replace(['\n', '\r'], " ")`. -/
def normalizeLineBreak (c : Char) : Char :=
  if c = '\n' ∨ c = '\r' then ' ' else c

/-- The line `render_stage` writes: CR and LF become spaces, then the line ends. -/
def renderedLine (text : Text) : Text :=
  text.map normalizeLineBreak

structure Boundary where
  ordinal : Nat
  start : Nat
  stop : Nat
  pushed : Nat
  audio : Nat
  deriving DecidableEq, Repr

/-- What `Boundary::decode` and `Journal::text` require of a stored boundary. -/
abbrev Boundary.Valid (b : Boundary) : Prop :=
  b.start < b.stop ∧ b.stop ≤ b.pushed

structure Region where
  boundary : Boundary
  text : Text
  deriving DecidableEq, Repr

/-- A region whose span is non-empty after `Pass::emit` clamps it to `pushed`. -/
def Region.Active (r : Region) : Bool :=
  decide (Boundary.Valid r.boundary)

/-- The regions after `Pass::emit`: the input `regions` are already clamped to
`pushed`, and this drops those whose clamped span is empty. -/
def detected (regions : List Region) : List Region :=
  regions.filter Region.Active

structure Record where
  boundary : Boundary
  text : Text
  deriving DecidableEq, Repr

namespace Region

def toRecord (r : Region) : Record :=
  ⟨r.boundary, r.text⟩

end Region

/-- One record per detected region, including blank results. -/
def continuousRecords (regions : List Region) : List Record :=
  regions.map Region.toRecord

/-- The lines `render_stage` writes: every non-blank record in order. -/
def renderRecords : List Record → List Text
  | [] => []
  | r :: rs =>
      if trimBlank r.text then renderRecords rs
      else renderedLine r.text :: renderRecords rs

/-- The uninterrupted run's transcript, written separately from `renderRecords`
so a regression in `renderRecords` cannot move both sides of a comparison. -/
def referenceLines : List Region → List Text
  | [] => []
  | r :: rs =>
      if trimBlank r.text then referenceLines rs
      else renderedLine r.text :: referenceLines rs

def continuousLines (regions : List Region) : List Text :=
  referenceLines regions

def countLines (records : List Record) : Nat :=
  (renderRecords records).length

structure State where
  /-- Regions taken in the current invocation, replayed or recognised. -/
  cursor : Nat
  /-- Records the journal held when the current invocation opened it. -/
  opened : Nat
  /-- Complete record frames currently on disk (a torn tail is not a record). -/
  records : List Record
  /-- How many of those frames are known synced. -/
  synced : Nat
  /-- Records replayed in the current invocation instead of running the ASR. -/
  replayed : Nat
  /-- ASR calls in the current invocation. -/
  asr : Nat
  /-- Whether a process is running. -/
  live : Bool
  /-- Whether disk ends in a torn frame that `Journal::new` / `read_frame` cuts. -/
  torn : Bool
  /-- The line count stored in the ending frame, when the journal has one. -/
  ending : Option Nat
  /-- Lines published at the output path, when publication happened. -/
  output : Option (List Text)
  /-- Whether the journal was removed after publication or `NoSpeech`. -/
  discarded : Bool

def initialState : State where
  cursor := 0
  opened := 0
  records := []
  synced := 0
  replayed := 0
  asr := 0
  live := true
  torn := false
  ending := none
  output := none
  discarded := false

inductive Finished (regions : List Region) : State → Prop where
  | published (s : State)
      (houtput : s.output = some (continuousLines regions))
      (hlive : s.live = false)
      (hdiscarded : s.discarded = true) :
      Finished regions s
  | noSpeech (s : State)
      (hempty : continuousLines regions = [])
      (houtput : s.output = none)
      (hlive : s.live = false)
      (hdiscarded : s.discarded = true) :
      Finished regions s

/-- Terminal transitions once every region is taken: write or check the
ending, discard the journal on `NoSpeech`, or publish the transcript. Each
requires every recorded frame to be consumed (`cursor = records.length`), so
surplus records reject the ending. -/
inductive TerminalStep (regions : List Region) : State → State → Prop where
  | finish (s : State)
      (hlive : s.live = true)
      (hcomplete : s.cursor = regions.length)
      (hcursor : s.cursor = s.records.length)
      (hsynced : s.synced = s.records.length)
      (hcount : 0 < countLines s.records)
      (hending : ∀ k, s.ending = some k → k = countLines s.records) :
      TerminalStep regions s
        { s with ending := some (countLines s.records) }
  | discard (s : State)
      (hlive : s.live = true)
      (hcomplete : s.cursor = regions.length)
      (hcursor : s.cursor = s.records.length)
      (hsynced : s.synced = s.records.length)
      (hempty : countLines s.records = 0)
      (hending : s.ending = none)
      (houtput : s.output = none) :
      TerminalStep regions s
        { s with live := false, discarded := true }
  | publish (s : State)
      (hlive : s.live = true)
      (hcomplete : s.cursor = regions.length)
      (hcursor : s.cursor = s.records.length)
      (hcount : 0 < countLines s.records)
      (hending : ∃ k, s.ending = some k ∧ k = countLines s.records)
      (houtput : s.output = none) :
      TerminalStep regions s
        { s with
            live := false
            output := some (renderRecords s.records)
            discarded := true }

/-- A terminal transition leaves the cursor alone. -/
theorem TerminalStep.cursor_eq {regions : List Region} {s t : State}
    (h : TerminalStep regions s t) : t.cursor = s.cursor := by
  cases h <;> rfl

/-- Transitions mirroring `Journal::text`, `append`, `cut`, `end`, `publish` and
the `NoSpeech` discard in `transcribe`. A write is `recognize` followed by
`commit` (its `sync_all`); a crash can land between them, leaving the frame
complete or torn. `reopen` cuts a torn tail and restarts replay from the first
region. `terminal` embeds `TerminalStep`: `discard` removes the journal without
writing an ending or output when every record renders blank; `publish`
requires at least one rendered line; all three require
`cursor = records.length`. -/
inductive Step (regions : List Region) : State → State → Prop where
  | replay (s : State) (rec : Record) (reg : Region)
      (hlive : s.live = true)
      (hbefore : s.cursor < s.opened)
      (hrecord : s.records[s.cursor]? = some rec)
      (hregion : regions[s.cursor]? = some reg)
      (hmatch : rec.boundary = reg.boundary) :
      Step regions s
        { s with cursor := s.cursor + 1, replayed := s.replayed + 1 }
  | recognize (s : State) (reg : Region)
      (hlive : s.live = true)
      (hcursor : s.cursor = s.records.length)
      (hsynced : s.synced = s.records.length)
      (hregion : regions[s.cursor]? = some reg) :
      Step regions s
        { s with
            cursor := s.cursor + 1
            records := s.records ++ [reg.toRecord]
            asr := s.asr + 1 }
  | commit (s : State)
      (hlive : s.live = true)
      (hsynced : s.synced ≤ s.records.length) :
      Step regions s
        { s with synced := s.records.length }
  | crashComplete (s : State) (hlive : s.live = true) :
      Step regions s
        { s with live := false, torn := false, synced := s.records.length }
  | crashTorn (s : State)
      (hlive : s.live = true)
      (hpending : s.synced < s.records.length) :
      Step regions s
        { s with
            live := false
            torn := true
            records := s.records.take s.synced }
  | reopen (s : State)
      (hnotlive : s.live = false)
      (houtput : s.output = none)
      (hnotdiscarded : s.discarded = false) :
      Step regions s
        { s with
            live := true
            torn := false
            cursor := 0
            opened := s.records.length
            synced := s.records.length
            replayed := 0
            asr := 0 }
  | terminal {s t : State} (hterm : TerminalStep regions s t) :
      Step regions s t

/-- The state update made by `Step.replay`. -/
def ReplayResult (s t : State) : Prop :=
  t = { s with cursor := s.cursor + 1, replayed := s.replayed + 1 }

namespace ReplayResult

theorem cursor {s t : State} (h : ReplayResult s t) : t.cursor = s.cursor + 1 := by
  unfold ReplayResult at h
  rw [h]

theorem replayed {s t : State} (h : ReplayResult s t) :
    t.replayed = s.replayed + 1 := by
  unfold ReplayResult at h
  rw [h]

end ReplayResult

/-- `crashComplete` and `crashTorn` leave the process stopped with the output
untouched. `publish` changes the output, and `discard` removes the journal, so
neither of those stalls. -/
def Stalls (s t : State) : Prop :=
  t.live = false ∧ t.output = s.output ∧ t.discarded = s.discarded

/-- A transition that keeps a recovered run going: a `Step` that is not a crash. -/
def LiveStep (regions : List Region) (s t : State) : Prop :=
  Step regions s t ∧ ¬ Stalls s t

theorem LiveStep.of_live {regions : List Region} {s t : State}
    (h : Step regions s t) (hlive : t.live = true) : LiveStep regions s t := by
  refine ⟨h, ?_⟩
  simp [Stalls, hlive]

/-- The result of `crashComplete` is a step that stalls. -/
theorem crashComplete_stalls (s : State) :
    Stalls s { s with live := false, torn := false, synced := s.records.length } :=
  ⟨rfl, rfl, rfl⟩

/-- The result of `crashTorn` is a step that stalls. -/
theorem crashTorn_stalls (s : State) :
    Stalls s { s with live := false, torn := true, records := s.records.take s.synced } :=
  ⟨rfl, rfl, rfl⟩

/-- Neither crash ends a `LiveStep`, so a `LiveStep` chain contains no crash. -/
theorem crash_not_liveStep {regions : List Region} (s : State) :
    ¬ LiveStep regions s { s with live := false, torn := false, synced := s.records.length } ∧
      ¬ LiveStep regions s
        { s with live := false, torn := true, records := s.records.take s.synced } :=
  ⟨fun h => h.2 (crashComplete_stalls s), fun h => h.2 (crashTorn_stalls s)⟩

inductive Reachable (regions : List Region) : State → Prop where
  | initial : Reachable regions initialState
  | step {s t : State} : Reachable regions s → Step regions s t → Reachable regions t

/-- A finite chain of transitions. `Reachable` fixes the start at `initialState`,
so it cannot say that a particular state leads to another; `Chain` names both
ends, which is what a completion claim needs. -/
inductive Chain (r : State → State → Prop) : State → State → Prop where
  | refl (s : State) : Chain r s s
  | step {s t u : State} : r s t → Chain r t u → Chain r s u

namespace Chain

theorem single {r : State → State → Prop} {s t : State} (h : r s t) : Chain r s t :=
  .step h (.refl t)

theorem append {r : State → State → Prop} {s t u : State} :
    Chain r s t → Chain r t u → Chain r s u
  | .refl _, h => h
  | .step h rest, h' => .step h (append rest h')

theorem mono {r q : State → State → Prop}
    (hsub : ∀ {s t : State}, r s t → q s t) {s t : State} (h : Chain r s t) :
    Chain q s t := by
  induction h with
  | refl s => exact .refl s
  | step hstep _ ih => exact .step (hsub hstep) ih

end Chain

/-- Reachability is a chain from the initial state. -/
theorem chain_of_reachable {regions : List Region} {s : State}
    (h : Reachable regions s) : Chain (Step regions) initialState s := by
  induction h with
  | initial => exact .refl _
  | step _ hstep ih => exact Chain.append ih (Chain.single hstep)

theorem reachable_of_chain {regions : List Region} {s : State} (hs : Reachable regions s) :
    ∀ {t : State}, Chain (Step regions) s t → Reachable regions t
  | _, .refl _ => hs
  | _, .step hstep rest => reachable_of_chain (Reachable.step hs hstep) rest

/-- `Reachable` is `Chain` from `initialState`, so a path claim from a named
state is neither more nor less than the old reachability. -/
theorem reachable_iff_chain {regions : List Region} {t : State} :
    Reachable regions t ↔ Chain (Step regions) initialState t :=
  ⟨chain_of_reachable, reachable_of_chain .initial⟩

/-- The stall-free continuation is a path of `Step`s. -/
theorem chain_liveStep_is_step {regions : List Region} {s t : State}
    (h : Chain (LiveStep regions) s t) : Chain (Step regions) s t :=
  Chain.mono (fun hst => hst.1) h

structure Inv (regions : List Region) (s : State) : Prop where
  /-- The journal on disk is a prefix of the continuous run's records, blanks
  included. -/
  records_prefix : s.records <+: continuousRecords regions
  synced_bounds : s.synced ≤ s.records.length ∧ s.opened ≤ s.synced
  cursor_le_regions : s.cursor ≤ regions.length
  /-- Replay consumes exactly the committed prefix that existed at open, and
  every region taken is either replayed or one ASR call. -/
  replay_count :
    s.replayed = Nat.min s.cursor s.opened ∧
      s.asr = s.cursor - s.replayed
  live_bounds : s.live = true →
    s.cursor ≤ s.records.length ∧ s.records.length = s.opened + s.asr ∧
      s.torn = false ∧ s.output = none ∧ s.discarded = false
  ending_sound : ∀ k, s.ending = some k →
    s.synced = s.records.length ∧ s.records.length = regions.length ∧
      k = (continuousLines regions).length ∧ 0 < k
  /-- A published transcript is non-empty and matches the uninterrupted run. -/
  output_sound : ∀ out, s.output = some out →
    out = continuousLines regions ∧ out ≠ [] ∧ s.live = false ∧ s.discarded = true
  /-- Every discarded terminal state is silent: no speech and no output. -/
  discarded_sound : s.discarded = true →
    s.live = false ∧ (s.output = none → continuousLines regions = [])

namespace Inv

variable {regions : List Region} {s : State}

theorem synced_le_records (h : Inv regions s) : s.synced ≤ s.records.length :=
  h.synced_bounds.1

theorem opened_le_synced (h : Inv regions s) : s.opened ≤ s.synced :=
  h.synced_bounds.2

theorem replayed_eq (h : Inv regions s) : s.replayed = Nat.min s.cursor s.opened :=
  h.replay_count.1

theorem asr_eq (h : Inv regions s) : s.asr = s.cursor - s.replayed :=
  h.replay_count.2

theorem replayed_le_cursor (h : Inv regions s) : s.replayed ≤ s.cursor := by
  rw [h.replayed_eq]
  exact Nat.min_le_left _ _

theorem live_cursor_le_records (h : Inv regions s) (hlive : s.live = true) :
    s.cursor ≤ s.records.length :=
  (h.live_bounds hlive).1

theorem live_records_len (h : Inv regions s) (hlive : s.live = true) :
    s.records.length = s.opened + s.asr :=
  (h.live_bounds hlive).2.1

theorem live_not_torn (h : Inv regions s) (hlive : s.live = true) :
    s.torn = false :=
  (h.live_bounds hlive).2.2.1

theorem live_output_none (h : Inv regions s) (hlive : s.live = true) :
    s.output = none :=
  (h.live_bounds hlive).2.2.2.1

theorem live_not_discarded (h : Inv regions s) (hlive : s.live = true) :
    s.discarded = false :=
  (h.live_bounds hlive).2.2.2.2

end Inv

theorem renderRecords_continuousRecords (regions : List Region) :
    renderRecords (continuousRecords regions) = continuousLines regions := by
  induction regions with
  | nil => rfl
  | cons r rs ih =>
      by_cases h : trimBlank r.text = true
      · have hrec : renderRecords (continuousRecords (r :: rs))
            = renderRecords (continuousRecords rs) := by
          simp [continuousRecords, renderRecords, Region.toRecord, h]
        rw [hrec, ih]
        simp [continuousLines, referenceLines, h]
      · have hrec : renderRecords (continuousRecords (r :: rs))
            = renderedLine r.text :: renderRecords (continuousRecords rs) := by
          simp [continuousRecords, renderRecords, Region.toRecord, h]
        rw [hrec, ih]
        simp [continuousLines, referenceLines, h]

theorem Inv.records_length_le_regions {regions : List Region} {s : State}
    (hinv : Inv regions s) : s.records.length ≤ regions.length := by
  have h1 : s.records.length ≤ (continuousRecords regions).length := by
    obtain ⟨suffix, hsuffix⟩ := hinv.records_prefix
    rw [← hsuffix]
    simp [List.length_append]
  have h2 : (continuousRecords regions).length = regions.length := by
    simp [continuousRecords]
  omega

theorem isPrefix_of_length_eq {α : Type} {xs ys : List α}
    (h : xs <+: ys) (hl : xs.length = ys.length) : xs = ys := by
  obtain ⟨suffix, hsuffix⟩ := h
  have hsuf : suffix = [] := by
    have hl' : xs.length = (xs ++ suffix).length := by
      rw [hsuffix]
      exact hl
    cases suffix with
    | nil => rfl
    | cons a as => simp [List.length_append] at hl'
  rw [← hsuffix, hsuf]
  simp

theorem isPrefix_append_next {regions : List Region} {records : List Record}
    {cursor : Nat} {reg : Region}
    (hpre : records <+: continuousRecords regions)
    (hlen : cursor = records.length)
    (hregion : regions[cursor]? = some reg) :
    records ++ [reg.toRecord] <+: continuousRecords regions := by
  have hrec : records = (continuousRecords regions).take cursor := by
    obtain ⟨suffix, hsuffix⟩ := hpre
    rw [← hsuffix, hlen]
    exact (List.take_left).symm
  have hmap : (continuousRecords regions)[cursor]? = some reg.toRecord := by
    simp [continuousRecords, List.getElem?_map, hregion]
  have htake := List.take_add_one (l := continuousRecords regions) (i := cursor)
  rw [hmap] at htake
  have hpre' : records ++ [reg.toRecord] =
      (continuousRecords regions).take (cursor + 1) := by
    rw [hrec, htake]
    rfl
  rw [hpre']
  exact List.take_prefix (cursor + 1) (continuousRecords regions)

theorem records_of_live_complete {regions : List Region} {s : State}
    (hinv : Inv regions s) (hlive : s.live = true)
    (hcomplete : s.cursor = regions.length) :
    s.records = continuousRecords regions := by
  have h1 : regions.length ≤ s.records.length := by
    have := hinv.live_cursor_le_records hlive
    omega
  have h2 := hinv.records_length_le_regions
  have hpre := hinv.records_prefix
  have hlen : s.records.length = (continuousRecords regions).length := by
    simp [continuousRecords]
    omega
  exact isPrefix_of_length_eq hpre hlen

theorem initialInv (regions : List Region) : Inv regions initialState := by
  refine
    { records_prefix := ⟨continuousRecords regions, by simp [initialState]⟩
      synced_bounds := by simp [initialState]
      cursor_le_regions := by simp [initialState]
      replay_count := by simp [initialState]
      live_bounds := by intro _; simp [initialState]
      ending_sound := by intro k hk; simp [initialState] at hk
      output_sound := by intro out hout; simp [initialState] at hout
      discarded_sound := by intro h; simp [initialState] at h }

macro "inv_fields" : tactic =>
  `(tactic| refine
    { records_prefix := ?_
      synced_bounds := ?_
      cursor_le_regions := ?_
      replay_count := ?_
      live_bounds := ?_
      ending_sound := ?_
      output_sound := ?_
      discarded_sound := ?_ })

theorem step_preserves_inv {regions : List Region} {s t : State}
    (hstep : Step regions s t) (hinv : Inv regions s) : Inv regions t := by
  cases hstep with
  | replay rec reg hlive hbefore hrecord hregion hmatch =>
      have hrlen := hinv.records_length_le_regions
      have hrep_old : s.replayed = s.cursor := by
        have hmin_old : Nat.min s.cursor s.opened = s.cursor :=
          Nat.min_eq_left (Nat.le_of_lt hbefore)
        rw [hinv.replayed_eq, hmin_old]
      have hmin_new : Nat.min (s.cursor + 1) s.opened = s.cursor + 1 :=
        Nat.min_eq_left (by omega)
      have hasr_new : s.asr = (s.cursor + 1) - (s.replayed + 1) := by
        have h1 := hinv.asr_eq
        have h2 := hinv.replayed_le_cursor
        omega
      have hrec_new : s.cursor + 1 ≤ s.records.length :=
        Nat.le_trans (Nat.succ_le_of_lt hbefore)
          (Nat.le_trans hinv.opened_le_synced hinv.synced_le_records)
      have hcur_new : s.cursor + 1 ≤ regions.length :=
        Nat.le_trans hrec_new hrlen
      inv_fields
      · exact hinv.records_prefix
      · exact hinv.synced_bounds
      · exact hcur_new
      · refine ⟨?_, hasr_new⟩
        dsimp only
        rw [hmin_new]
        omega
      · intro _
        exact ⟨hrec_new, hinv.live_records_len hlive, hinv.live_not_torn hlive,
          hinv.live_output_none hlive, hinv.live_not_discarded hlive⟩
      · exact hinv.ending_sound
      · exact hinv.output_sound
      · exact hinv.discarded_sound
  | recognize reg hlive hcursor hsynced hregion =>
      have hpre := isPrefix_append_next hinv.records_prefix hcursor hregion
      have hlt : s.cursor < regions.length := by
        obtain ⟨hlt, _⟩ := List.getElem?_eq_some_iff.mp hregion
        exact hlt
      have hopen_le_cursor : s.opened ≤ s.cursor := by
        have h1 := hinv.opened_le_synced
        omega
      have hmin_old : Nat.min s.cursor s.opened = s.opened :=
        Nat.min_eq_right hopen_le_cursor
      have hmin_new : Nat.min (s.cursor + 1) s.opened = s.opened :=
        Nat.min_eq_right (by omega)
      have hrep_old : s.replayed = s.opened := by
        rw [hinv.replayed_eq, hmin_old]
      have hasr_new : s.asr + 1 = (s.cursor + 1) - s.replayed := by
        have h1 := hinv.asr_eq
        have h2 := hinv.replayed_le_cursor
        omega
      inv_fields
      · exact hpre
      · constructor
        · simp [List.length_append]; omega
        · exact hinv.opened_le_synced
      · dsimp only; omega
      · refine ⟨by dsimp only; rw [hmin_new]; exact hrep_old, hasr_new⟩
      · intro _
        refine ⟨?_, ?_, ?_, ?_, ?_⟩
        · simp [List.length_append, hcursor]
        · simp [List.length_append]
          have h := hinv.live_records_len hlive
          omega
        · exact hinv.live_not_torn hlive
        · exact hinv.live_output_none hlive
        · exact hinv.live_not_discarded hlive
      · intro k hk
        dsimp only at hk ⊢
        have hkold : s.ending = some k := hk
        have hsnd := hinv.ending_sound k hkold
        obtain ⟨_, hlenr, _, _⟩ := hsnd
        exfalso
        omega
      · intro out hout
        have hnone := hinv.live_output_none hlive
        rw [hnone] at hout
        cases hout
      · intro h
        have hfalse := hinv.live_not_discarded hlive
        rw [hfalse] at h
        cases h
  | commit hlive hsynced =>
      inv_fields
      · exact hinv.records_prefix
      · exact ⟨Nat.le_refl _, Nat.le_trans hinv.opened_le_synced hinv.synced_le_records⟩
      · exact hinv.cursor_le_regions
      · exact hinv.replay_count
      · exact hinv.live_bounds
      · intro k hk
        have hsnd := hinv.ending_sound k hk
        exact ⟨rfl, hsnd.2.1, hsnd.2.2.1, hsnd.2.2.2⟩
      · exact hinv.output_sound
      · exact hinv.discarded_sound
  | crashComplete hlive =>
      inv_fields
      · exact hinv.records_prefix
      · exact ⟨Nat.le_refl _, Nat.le_trans hinv.opened_le_synced hinv.synced_le_records⟩
      · exact hinv.cursor_le_regions
      · exact hinv.replay_count
      · intro h; cases h
      · intro k hk
        have hsnd := hinv.ending_sound k hk
        exact ⟨rfl, hsnd.2.1, hsnd.2.2.1, hsnd.2.2.2⟩
      · intro out hout
        have hsnd := hinv.output_sound out hout
        have hfalse := hsnd.2.2.1
        rw [hfalse] at hlive
        cases hlive
      · intro h
        have hsnd := hinv.discarded_sound h
        have hfalse := hsnd.1
        rw [hfalse] at hlive
        cases hlive
  | crashTorn hlive hpending =>
      have hpre : s.records.take s.synced <+: continuousRecords regions :=
        List.IsPrefix.trans (List.take_prefix s.synced s.records) hinv.records_prefix
      inv_fields
      · exact hpre
      · refine ⟨?_, ?_⟩
        · dsimp only
          simp [List.length_take]
          omega
        · exact hinv.opened_le_synced
      · exact hinv.cursor_le_regions
      · exact hinv.replay_count
      · intro h; cases h
      · intro k hk
        have hsnd := hinv.ending_sound k hk
        have hfalse := hsnd.1
        omega
      · intro out hout
        have hsnd := hinv.output_sound out hout
        have hfalse := hsnd.2.2.1
        rw [hfalse] at hlive
        cases hlive
      · intro h
        have hsnd := hinv.discarded_sound h
        have hfalse := hsnd.1
        rw [hfalse] at hlive
        cases hlive
  | reopen hnotlive houtput hnotdiscarded =>
      inv_fields
      · exact hinv.records_prefix
      · refine ⟨Nat.le_refl _, Nat.le_refl _⟩
      · simp
      · simp
      · intro _
        refine ⟨by simp, by simp, rfl, houtput, hnotdiscarded⟩
      · intro k hk
        have hsnd := hinv.ending_sound k hk
        exact ⟨rfl, hsnd.2.1, hsnd.2.2.1, hsnd.2.2.2⟩
      · intro out hout
        rw [houtput] at hout
        cases hout
      · intro h
        rw [hnotdiscarded] at h
        cases h
  | terminal hterm =>
      cases hterm with
      | finish hlive hcomplete hcursor hsynced hcount hending =>
          have hrecs := records_of_live_complete hinv hlive hcomplete
          have hlen : s.records.length = regions.length := by
            rw [hrecs]
            simp [continuousRecords]
          have hsound : countLines s.records = (continuousLines regions).length := by
            unfold countLines
            rw [hrecs, renderRecords_continuousRecords]
          inv_fields
          · exact hinv.records_prefix
          · exact hinv.synced_bounds
          · exact hinv.cursor_le_regions
          · exact hinv.replay_count
          · exact hinv.live_bounds
          · intro k hk
            dsimp only at hk
            have hk_eq : k = countLines s.records :=
              (Option.some.inj hk).symm
            subst hk_eq
            exact ⟨hsynced, hlen, hsound, hcount⟩
          · intro out hout
            have hsnd := hinv.output_sound out hout
            have hfalse := hsnd.2.2.1
            rw [hfalse] at hlive
            cases hlive
          · intro h
            have hfalse := hinv.live_not_discarded hlive
            rw [hfalse] at h
            cases h
      | discard hlive hcomplete hcursor hsynced hempty hending houtput =>
          have hrecs := records_of_live_complete hinv hlive hcomplete
          have hlines_len : (continuousLines regions).length = 0 := by
            unfold countLines at hempty
            rw [hrecs, renderRecords_continuousRecords] at hempty
            exact hempty
          have hlines_empty : continuousLines regions = [] := by
            cases h : continuousLines regions with
            | nil => rfl
            | cons x xs => simp [h] at hlines_len
          inv_fields
          · exact hinv.records_prefix
          · exact hinv.synced_bounds
          · exact hinv.cursor_le_regions
          · exact hinv.replay_count
          · intro h; cases h
          · intro k hk
            dsimp only at hk
            rw [hending] at hk
            cases hk
          · intro out hout
            dsimp only at hout
            rw [houtput] at hout
            cases hout
          · intro _
            exact ⟨rfl, fun _ => hlines_empty⟩
      | publish hlive hcomplete hcursor hcount hending houtput =>
          have hrecs := records_of_live_complete hinv hlive hcomplete
          have hlines : renderRecords s.records = continuousLines regions := by
            rw [hrecs]
            exact renderRecords_continuousRecords regions
          have hnonempty : renderRecords s.records ≠ [] := by
            unfold countLines at hcount
            intro h
            rw [h] at hcount
            simp at hcount
          inv_fields
          · exact hinv.records_prefix
          · exact hinv.synced_bounds
          · exact hinv.cursor_le_regions
          · exact hinv.replay_count
          · intro h; cases h
          · exact hinv.ending_sound
          · intro out hout
            dsimp only at hout
            have hout_eq : out = renderRecords s.records :=
              (Option.some.inj hout).symm
            subst hout_eq
            exact ⟨hlines, hnonempty, rfl, rfl⟩
          · intro _
            refine ⟨rfl, ?_⟩
            intro hnone
            dsimp only at hnone
            simp at hnone

theorem reachable_inv {regions : List Region} {s : State}
    (h : Reachable regions s) : Inv regions s := by
  induction h with
  | initial => exact initialInv regions
  | step _ hstep ih => exact step_preserves_inv hstep ih

/-- The journal on disk is always a prefix of the uninterrupted run's records,
blanks included. -/
theorem records_are_prefix {regions : List Region} {s : State}
    (h : Reachable regions s) : s.records <+: continuousRecords regions :=
  (reachable_inv h).records_prefix

/-- Replay takes only the committed prefix that existed when the invocation
opened, and every region taken is either replayed or one ASR call. -/
theorem replay_skips_recognition {regions : List Region} {s : State}
    (h : Reachable regions s) :
    s.replayed = Nat.min s.cursor s.opened ∧
      s.asr = s.cursor - s.replayed :=
  (reachable_inv h).replay_count

/-- ASR calls in an invocation are exactly the regions taken beyond the
committed prefix; a committed record is never recognised again. -/
theorem asr_calls_only_for_uncommitted {regions : List Region} {s : State}
    (h : Reachable regions s) :
    s.asr = s.cursor - Nat.min s.cursor s.opened := by
  have hi := reachable_inv h
  rw [hi.asr_eq, hi.replayed_eq]

/-- On completion the invocation replayed every committed record and called
the ASR only for the rest. -/
theorem completion_replay_count {regions : List Region} {s : State}
    (h : Reachable regions s) (hcomplete : s.cursor = regions.length) :
    s.replayed = s.opened ∧ s.asr = regions.length - s.opened := by
  have hi := reachable_inv h
  have hopen : s.opened ≤ regions.length := by
    have h1 := hi.opened_le_synced
    have h2 := hi.synced_le_records
    have h3 := hi.records_length_le_regions
    omega
  have hmin : Nat.min s.cursor s.opened = s.opened := by
    rw [hcomplete]
    exact Nat.min_eq_right hopen
  have hrep := hi.replayed_eq
  rw [hmin] at hrep
  refine ⟨hrep, ?_⟩
  have hasr := hi.asr_eq
  rw [hrep, hcomplete] at hasr
  exact hasr

/-- A completed live run's journal holds exactly the uninterrupted records,
blanks included. -/
theorem completed_records_are_continuous {regions : List Region} {s : State}
    (h : Reachable regions s) (hlive : s.live = true)
    (hcomplete : s.cursor = regions.length) :
    s.records = continuousRecords regions :=
  records_of_live_complete (reachable_inv h) hlive hcomplete

/-- The stored ending counts the reference transcript's lines, not blank
records. -/
theorem ending_counts_lines {regions : List Region} {s : State} {k : Nat}
    (h : Reachable regions s) (hk : s.ending = some k) :
    k = (continuousLines regions).length :=
  ((reachable_inv h).ending_sound k hk).2.2.1

/-- A recovered run's published transcript equals the uninterrupted run's
transcript, for any region list and any finite sequence of crashes. -/
theorem completed_transcript_matches_continuous
    {regions : List Region} {s : State} {out : List Text}
    (h : Reachable regions s) (hout : s.output = some out) :
    out = continuousLines regions :=
  ((reachable_inv h).output_sound out hout).1

/-- Looking up a position inside a prefix finds the same element in the whole. -/
theorem isPrefix_getElem? {α : Type} {xs ys : List α} {i : Nat}
    (h : xs <+: ys) (hi : i < xs.length) : xs[i]? = ys[i]? := by
  obtain ⟨suffix, rfl⟩ := h
  rw [List.getElem?_append]
  simp [hi]

/-- A state whose stored record boundary differs from the re-detected region's
boundary has no transition with the shape of `Step.replay`: the actual
`Step.replay` constructor cannot fire. -/
theorem replay_impossible_of_mismatch (regions : List Region) (s : State)
    (rec : Record) (reg : Region)
    (hrecord : s.records[s.cursor]? = some rec)
    (hregion : regions[s.cursor]? = some reg)
    (hmismatch : rec.boundary ≠ reg.boundary) :
    ∀ t, ¬ (Step regions s t ∧ ReplayResult s t) := by
  intro t h
  obtain ⟨hstep, hshape⟩ := h
  cases hstep with
  | replay rec' reg' hlive hbefore hrecord' hregion' hmatch =>
      have hrec_eq : rec' = rec := by
        rw [hrecord'] at hrecord
        exact Option.some.inj hrecord
      have hreg_eq : reg' = reg := by
        rw [hregion'] at hregion
        exact Option.some.inj hregion
      rw [hrec_eq, hreg_eq] at hmatch
      exact hmismatch hmatch
  | recognize reg' hlive hcursor hsynced hregion' =>
      have hr := hshape.replayed
      simp at hr
  | commit hlive hsynced =>
      have hc := hshape.cursor
      simp at hc
  | crashComplete hlive =>
      have hc := hshape.cursor
      simp at hc
  | crashTorn hlive hpending =>
      have hc := hshape.cursor
      simp at hc
  | reopen hnotlive houtput hnotdiscarded =>
      have hc := hshape.cursor
      simp at hc
  | terminal hterm =>
      have hc := hshape.cursor
      have ht := TerminalStep.cursor_eq hterm
      omega

/-- Surplus recorded frames (`cursor < records.length`) reject every terminal
transition: `finish`, `discard` and `publish` each require
`cursor = records.length`, so they cannot fire before the surplus frames are
consumed. -/
theorem surplus_records_reject_terminal {regions : List Region} {s t : State}
    (hsurplus : s.cursor < s.records.length) :
    ¬ TerminalStep regions s t := by
  intro hterm
  cases hterm with
  | finish hlive hcomplete hcursor hsynced hcount hending => omega
  | discard hlive hcomplete hcursor hsynced hempty hending houtput => omega
  | publish hlive hcomplete hcursor hcount hending houtput => omega

def pendingWrites (s : State) : Nat :=
  if s.synced < s.records.length then 1 else 0

def progressMeasure (regions : List Region) (s : State) : Nat :=
  (regions.length - s.cursor) * 2 + pendingWrites s

/-- From a live, unpublished state there exists a finite stall-free completion
path: it commits pending writes, replays or recognises regions, then publishes
a non-empty transcript or discards the journal on `NoSpeech`. The proof inducts
on `progressMeasure`, which decreases on the commit, replay and recognition
steps that path chooses; it does not claim progress on every enabled step. -/
theorem live_completion_aux (regions : List Region) :
    ∀ (k : Nat) (s : State),
      Reachable regions s →
      s.live = true →
      s.output = none →
      progressMeasure regions s ≤ k →
      ∃ t, Chain (LiveStep regions) s t ∧ Finished regions t := by
  intro k
  induction k using Nat.strongRecOn with
  | ind n ih =>
      intro s hs hlive hout hk
      have hinv := reachable_inv hs
      have advance : ∀ t, Step regions s t → t.live = true → t.output = none →
          progressMeasure regions t < progressMeasure regions s →
          ∃ u, Chain (LiveStep regions) s u ∧ Finished regions u := by
        intro t hstep hliveT houtT hdec
        have hreach : Reachable regions t := Reachable.step hs hstep
        obtain ⟨u, hchain, hfin⟩ := ih (progressMeasure regions t)
          (Nat.lt_of_lt_of_le hdec hk) t hreach hliveT houtT (Nat.le_refl _)
        exact ⟨u, Chain.step (LiveStep.of_live hstep hliveT) hchain, hfin⟩
      by_cases hpending : s.synced < s.records.length
      · let t : State := { s with synced := s.records.length }
        have hstep : Step regions s t := Step.commit s hlive (Nat.le_of_lt hpending)
        have hdec : progressMeasure regions t < progressMeasure regions s := by
          simp [progressMeasure, pendingWrites, hpending, t]
        exact advance t hstep hlive hout hdec
      · have hsynced_eq : s.synced = s.records.length := by
          have h1 := hinv.synced_le_records
          omega
        by_cases hcursor_lt : s.cursor < regions.length
        · by_cases hbefore : s.cursor < s.opened
          · have hlt_records : s.cursor < s.records.length := by
              have h1 := hinv.opened_le_synced
              omega
            let stored := s.records[s.cursor]'hlt_records
            have hrecord : s.records[s.cursor]? = some stored :=
              List.getElem?_eq_getElem hlt_records
            have hreglt : s.cursor < regions.length := hcursor_lt
            let reg := regions[s.cursor]'hreglt
            have hregion : regions[s.cursor]? = some reg :=
              List.getElem?_eq_getElem hreglt
            have hmatch : stored.boundary = reg.boundary := by
              have hprefix_lookup := isPrefix_getElem? hinv.records_prefix hlt_records
              have hmap : (continuousRecords regions)[s.cursor]? = some reg.toRecord := by
                simp [continuousRecords, List.getElem?_map, hregion]
              have hsome : some stored = some reg.toRecord := by
                rw [← hrecord, hprefix_lookup, hmap]
              have heq : stored = reg.toRecord := Option.some.inj hsome
              exact congrArg Record.boundary heq
            let t : State := { s with cursor := s.cursor + 1, replayed := s.replayed + 1 }
            have hstep : Step regions s t :=
              Step.replay s stored reg hlive hbefore hrecord hregion hmatch
            have hdec : progressMeasure regions t < progressMeasure regions s := by
              simp [progressMeasure, pendingWrites, hpending, t]
              omega
            exact advance t hstep hlive hout hdec
          · have hopened_le : s.opened ≤ s.cursor := by omega
            have hrep_eq : s.replayed = s.opened := by
              rw [hinv.replayed_eq]
              exact Nat.min_eq_right hopened_le
            have hasr_eq : s.asr = s.cursor - s.opened := by
              have h := hinv.asr_eq
              rw [hrep_eq] at h
              exact h
            have hrecords_len : s.records.length = s.cursor := by
              have h := hinv.live_records_len hlive
              rw [hasr_eq] at h
              omega
            have hcursor_eq : s.cursor = s.records.length := hrecords_len.symm
            let reg := regions[s.cursor]'hcursor_lt
            have hregion : regions[s.cursor]? = some reg :=
              List.getElem?_eq_getElem hcursor_lt
            let t : State :=
              { s with
                  cursor := s.cursor + 1
                  records := s.records ++ [reg.toRecord]
                  asr := s.asr + 1 }
            have hstep : Step regions s t :=
              Step.recognize s reg hlive hcursor_eq hsynced_eq hregion
            have hdec : progressMeasure regions t < progressMeasure regions s := by
              have hmS : progressMeasure regions s =
                  (regions.length - s.cursor) * 2 := by
                unfold progressMeasure pendingWrites
                simp [hpending]
              have hmT : progressMeasure regions t =
                  (regions.length - (s.cursor + 1)) * 2 + 1 := by
                unfold progressMeasure pendingWrites
                dsimp only [t]
                have hp : s.synced < (s.records ++ [reg.toRecord]).length := by
                  simp only [List.length_append, List.length_singleton]
                  omega
                split
                · rfl
                · rename_i hnot
                  exact absurd hp hnot
              rw [hmS, hmT]
              omega
            exact advance t hstep hlive hout hdec
        · have hcomplete : s.cursor = regions.length := by
            have hle := hinv.cursor_le_regions
            omega
          have hrecs := records_of_live_complete hinv hlive hcomplete
          have hcount_sound : countLines s.records =
              (continuousLines regions).length := by
            unfold countLines
            rw [hrecs, renderRecords_continuousRecords]
          have hlen : s.records.length = regions.length := by
            rw [hrecs]
            simp [continuousRecords]
          have hcursor_records : s.cursor = s.records.length := by omega
          by_cases hempty : countLines s.records = 0
          · have hlines_empty : continuousLines regions = [] := by
              have hzero : (continuousLines regions).length = 0 := by omega
              cases h : continuousLines regions with
              | nil => rfl
              | cons x xs => simp [h] at hzero
            have hending_none : s.ending = none := by
              cases h : s.ending with
              | none => rfl
              | some k =>
                  have hsnd := hinv.ending_sound k h
                  have hpos := hsnd.2.2.2
                  have hk := hsnd.2.2.1
                  omega
            let t : State := { s with live := false, discarded := true }
            have hstep : Step regions s t :=
              Step.terminal
                (TerminalStep.discard s hlive hcomplete hcursor_records hsynced_eq
                  hempty hending_none hout)
            have hdiscard_live : LiveStep regions s t := by
              refine ⟨hstep, ?_⟩
              simp [Stalls, t, hout, hinv.live_not_discarded hlive]
            refine ⟨t, Chain.single hdiscard_live, ?_⟩
            exact Finished.noSpeech t hlines_empty hout rfl rfl
          · have hcount_pos : 0 < countLines s.records := by omega
            have hending : ∀ k, s.ending = some k → k = countLines s.records := by
              intro k hk
              have hkref := (hinv.ending_sound k hk).2.2.1
              omega
            let t1 : State := { s with ending := some (countLines s.records) }
            have hstep1 : Step regions s t1 :=
              Step.terminal
                (TerminalStep.finish s hlive hcomplete hcursor_records hsynced_eq
                  hcount_pos hending)
            have hlive1 : t1.live = true := hlive
            have hout1 : t1.output = none := hout
            have hcount1 : 0 < countLines t1.records := by
              change 0 < countLines s.records
              exact hcount_pos
            have hcursor1 : t1.cursor = t1.records.length := by
              simpa [t1] using hcursor_records
            have hending1 : ∃ k, t1.ending = some k ∧ k = countLines t1.records := by
              refine ⟨countLines s.records, ?_, ?_⟩
              · simp [t1]
              · simp [t1]
            let t2 : State :=
              { t1 with
                  live := false
                  output := some (renderRecords t1.records)
                  discarded := true }
            have hstep2 : Step regions t1 t2 :=
              Step.terminal
                (TerminalStep.publish t1 hlive1 hcomplete hcursor1 hcount1
                  hending1 hout1)
            have hpublish : LiveStep regions t1 t2 := by
              refine ⟨hstep2, ?_⟩
              intro hstall
              have hdisc := hinv.live_not_discarded hlive1
              simp [Stalls, t2, t1, hout, hdisc] at hstall
            have hlines : renderRecords t1.records = continuousLines regions := by
              change renderRecords s.records = continuousLines regions
              rw [hrecs]
              exact renderRecords_continuousRecords regions
            refine ⟨t2, ?_, ?_⟩
            · exact Chain.step (LiveStep.of_live hstep1 hlive1)
                (Chain.step hpublish (Chain.refl t2))
            · refine Finished.published t2 ?_ rfl rfl
              change some (renderRecords t1.records) = some (continuousLines regions)
              rw [hlines]

/-- Every reachable state has a finite path of live steps to the run's outcome:
a published non-empty transcript, or `NoSpeech` with the journal discarded.
No step on that path is a crash. The theorem asserts existence of a completion
path, not that every live step decreases `progressMeasure` or terminates. -/
theorem recovery_completes (regions : List Region) (s : State)
    (hs : Reachable regions s) :
    ∃ t, Chain (LiveStep regions) s t ∧ Reachable regions t ∧ Finished regions t := by
  by_cases houtsome : ∃ out, s.output = some out
  · obtain ⟨out, hout⟩ := houtsome
    have hi := reachable_inv hs
    have hsnd := hi.output_sound out hout
    have hout_lines : s.output = some (continuousLines regions) := by
      rw [hout, hsnd.1]
    refine ⟨s, Chain.refl s, hs, ?_⟩
    exact Finished.published s hout_lines hsnd.2.2.1 hsnd.2.2.2
  · have houtput_none : s.output = none := by
      cases h : s.output with
      | none => rfl
      | some out => exact absurd ⟨out, h⟩ houtsome
    by_cases hlive : s.live = true
    · obtain ⟨t, hchain, hfin⟩ := live_completion_aux regions
        (progressMeasure regions s) s hs hlive houtput_none (Nat.le_refl _)
      have hreach : Reachable regions t :=
        reachable_of_chain hs (chain_liveStep_is_step hchain)
      exact ⟨t, hchain, hreach, hfin⟩
    · have hnotlive : s.live = false := by
        cases h : s.live <;> simp_all
      by_cases hdiscarded : s.discarded = true
      · have hi := reachable_inv hs
        have hdisc := hi.discarded_sound hdiscarded
        have hempty : continuousLines regions = [] := hdisc.2 houtput_none
        refine ⟨s, Chain.refl s, hs, ?_⟩
        exact Finished.noSpeech s hempty houtput_none hnotlive hdiscarded
      · have hnotdiscarded : s.discarded = false := by
          cases h : s.discarded <;> simp_all
        let t : State :=
          { s with
              live := true
              torn := false
              cursor := 0
              opened := s.records.length
              synced := s.records.length
              replayed := 0
              asr := 0 }
        have hstep : Step regions s t := Step.reopen s hnotlive houtput_none hnotdiscarded
        have hreopen : LiveStep regions s t := ⟨hstep, by simp [Stalls, t]⟩
        have hreach : Reachable regions t := Reachable.step hs hstep
        have hliveT : t.live = true := rfl
        have houtT : t.output = none := houtput_none
        obtain ⟨u, hchain, hfin⟩ :=
          live_completion_aux regions (progressMeasure regions t) t hreach hliveT
            houtT (Nat.le_refl _)
        have hpath : Chain (LiveStep regions) s u := Chain.step hreopen hchain
        exact ⟨u, hpath, reachable_of_chain hs (chain_liveStep_is_step hpath), hfin⟩

/-- A non-empty uninterrupted transcript is always published, never discarded
as silence. -/
theorem recovery_publishes_nonempty (regions : List Region) (s : State)
    (hs : Reachable regions s) (hlines : continuousLines regions ≠ []) :
    ∃ t, Chain (LiveStep regions) s t ∧ Reachable regions t ∧
      t.output = some (continuousLines regions) ∧ t.live = false ∧
      t.discarded = true := by
  obtain ⟨t, hchain, hreach, hfin⟩ := recovery_completes regions s hs
  cases hfin with
  | published hout hlive hdisc => exact ⟨t, hchain, hreach, hout, hlive, hdisc⟩
  | noSpeech hempty _ _ _ => exact absurd hempty hlines

/-- An empty uninterrupted transcript is `NoSpeech`: the journal is discarded
and no empty transcript is published. -/
theorem recovery_discards_no_speech (regions : List Region) (s : State)
    (hs : Reachable regions s) (hempty : continuousLines regions = []) :
    ∃ t, Chain (LiveStep regions) s t ∧ Reachable regions t ∧
      t.output = none ∧ t.discarded = true ∧ t.live = false := by
  obtain ⟨t, hchain, hreach, hfin⟩ := recovery_completes regions s hs
  cases hfin with
  | published hout hlive hdisc =>
      have hinvT := reachable_inv hreach
      have hne := (hinvT.output_sound _ hout).2.1
      rw [hempty] at hne
      exact absurd rfl hne
  | noSpeech _ hout hlive hdisc =>
      exact ⟨t, hchain, hreach, hout, hdisc, hlive⟩

/-- A single blank character is enough to make text render to no line. -/
theorem continuousLines_eq_nil_of_all_blank {regions : List Region}
    (h : ∀ r ∈ regions, trimBlank r.text = true) :
    continuousLines regions = [] := by
  induction regions with
  | nil => rfl
  | cons r rs ih =>
      have hr : trimBlank r.text = true := h r (by simp)
      have hrs : ∀ x ∈ rs, trimBlank x.text = true := by
        intro x hx
        exact h x (by simp [hx])
      have hrest : referenceLines rs = [] := by
        simpa [continuousLines] using ih hrs
      simp [continuousLines, referenceLines, hr, hrest]

/-- All-whitespace input completes as `NoSpeech` with the journal discarded;
it never publishes an empty transcript. -/
theorem all_blank_regions_discard_not_publish (regions : List Region)
    (hblank : ∀ r ∈ regions, trimBlank r.text = true) :
    continuousLines regions = [] ∧
      ∀ s, Reachable regions s →
        ∃ t, Chain (LiveStep regions) s t ∧
          t.output = none ∧ t.discarded = true ∧ t.live = false := by
  have hlines := continuousLines_eq_nil_of_all_blank hblank
  refine ⟨hlines, ?_⟩
  intro s hs
  obtain ⟨t, hchain, _, hout, hdisc, hlive⟩ :=
    recovery_discards_no_speech regions s hs hlines
  exact ⟨t, hchain, hout, hdisc, hlive⟩

/-- When every region trims blank, every reachable state has no published
output: `Inv.output_sound` forces any output to be the empty transcript, which
it also forbids. -/
theorem all_blank_reachable_output_none (regions : List Region)
    (hblank : ∀ r ∈ regions, trimBlank r.text = true) :
    ∀ s, Reachable regions s → s.output = none := by
  have hlines := continuousLines_eq_nil_of_all_blank hblank
  intro s hs
  cases hout : s.output with
  | none => rfl
  | some out =>
      have hsnd := (reachable_inv hs).output_sound out hout
      rw [hlines] at hsnd
      exact absurd hsnd.1 hsnd.2.1

/-- Every detection whose span is zero-interval after clamping to `pushed` is
dropped before the journal. -/
theorem zero_interval_regions_are_skipped (regions : List Region)
    (hzero : ∀ r ∈ regions, r.boundary.start = r.boundary.stop) :
    detected regions = [] := by
  unfold detected
  apply List.filter_eq_nil_iff.mpr
  intro r hr
  have hrzero : r.boundary.start = r.boundary.stop := hzero r hr
  simp [Region.Active, Boundary.Valid, hrzero]

/-- A run whose detections are all zero-interval has no records and completes
as `NoSpeech`, discarding the journal instead of publishing. -/
theorem zero_interval_regions_discard_not_publish (regions : List Region)
    (hzero : ∀ r ∈ regions, r.boundary.start = r.boundary.stop) :
    detected regions = [] ∧
      ∀ s, Reachable (detected regions) s →
        ∃ t, Chain (LiveStep (detected regions)) s t ∧
          t.output = none ∧ t.discarded = true ∧ t.live = false := by
  have hdet := zero_interval_regions_are_skipped regions hzero
  refine ⟨hdet, ?_⟩
  rw [hdet]
  intro s hs
  have h := (all_blank_regions_discard_not_publish ([] : List Region) (by simp)).2 s hs
  simpa using h

private def sampleBoundary (ordinal : Nat) : Boundary :=
  { ordinal := ordinal
    start := ordinal * 16_000 + 1_000
    stop := ordinal * 16_000 + 3_000
    pushed := (ordinal + 1) * 16_000
    audio := ordinal }

private def emptyBoundary : Boundary :=
  { ordinal := 2
    start := 1_000
    stop := 1_000
    pushed := 16_000
    audio := 2 }

private def blankRegion : Region :=
  { boundary := sampleBoundary 0, text := [' ', '\n'] }

private def fullWidthBlankRegion : Region :=
  { boundary := sampleBoundary 0, text := ['\u3000', '\r', '\n'] }

private def zeroSpanRegion : Region :=
  { boundary := emptyBoundary, text := ['s', 'p', 'e', 'e', 'c', 'h'] }

private def speechRegion : Region :=
  { boundary := sampleBoundary 1, text := ['a', '\n', 'b'] }

/-- Rust's `str::trim` treats Unicode `White_Space`, including the ideographic
space U+3000, as blank and not U+200B, and `replace(['\n', '\r'], " ")` maps
each CR and LF to one space. -/
theorem rust_whitespace_and_line_breaks :
    isWhiteSpace '\u200B' = false ∧
      trimBlank ['\u3000'] = true ∧
      trimBlank ['\u00A0', '\u2028'] = true ∧
      trimBlank ['\u200B'] = false ∧
      renderedLine ['a', '\r', '\n', '\u3000'] = ['a', ' ', ' ', '\u3000'] := by
  decide

/-- A concrete sequence with a whitespace-only region: the blank result is
kept as a record, is omitted from the transcript, and a newline in a text
result becomes a space. -/
theorem whitespace_is_recorded_but_not_rendered :
    (continuousRecords [blankRegion, speechRegion]).length = 2 ∧
      (continuousLines [blankRegion, speechRegion]).length = 1 ∧
      continuousLines [blankRegion, speechRegion] = [['a', ' ', 'b']] := by
  decide

/-- Empty spans are dropped before the journal, and a list containing only
blank or zero-interval regions renders to no lines. -/
theorem zero_interval_is_not_active :
    detected [zeroSpanRegion, speechRegion] = [speechRegion] ∧
      detected [fullWidthBlankRegion, zeroSpanRegion] = [fullWidthBlankRegion] ∧
      continuousLines (detected [fullWidthBlankRegion, zeroSpanRegion]) = [] ∧
      ¬ Boundary.Valid emptyBoundary := by
  decide

/-- Blank full-width text plus a zero-interval speech detection complete as
`NoSpeech`: the journal is discarded and no transcript is published. -/
theorem all_blank_and_zero_interval_discard_not_publish :
    detected [fullWidthBlankRegion, zeroSpanRegion] = [fullWidthBlankRegion] ∧
      continuousLines (detected [fullWidthBlankRegion, zeroSpanRegion]) = [] ∧
      ∀ s, Reachable (detected [fullWidthBlankRegion, zeroSpanRegion]) s →
        ∃ t, Chain (LiveStep (detected [fullWidthBlankRegion, zeroSpanRegion])) s t ∧
          t.output = none ∧ t.discarded = true ∧ t.live = false := by
  have hdet : detected [fullWidthBlankRegion, zeroSpanRegion] = [fullWidthBlankRegion] :=
    by decide
  refine ⟨hdet, ?_, ?_⟩
  · rw [hdet]
    decide
  · rw [hdet]
    intro s hs
    have hblank : ∀ r ∈ [fullWidthBlankRegion], trimBlank r.text = true := by
      intro r hr
      rw [List.mem_singleton] at hr
      subst hr
      decide
    exact (all_blank_regions_discard_not_publish [fullWidthBlankRegion] hblank).2 s hs

run_cmd do
  for theoremName in [``records_are_prefix, ``replay_skips_recognition,
      ``asr_calls_only_for_uncommitted, ``completion_replay_count,
      ``completed_records_are_continuous, ``ending_counts_lines,
      ``completed_transcript_matches_continuous,
      ``replay_impossible_of_mismatch,
      ``surplus_records_reject_terminal,
      ``reachable_iff_chain, ``chain_liveStep_is_step, ``crashComplete_stalls,
      ``crashTorn_stalls, ``crash_not_liveStep,
      ``recovery_completes, ``recovery_publishes_nonempty,
      ``recovery_discards_no_speech,
      ``all_blank_regions_discard_not_publish,
      ``all_blank_reachable_output_none,
      ``zero_interval_regions_are_skipped,
      ``zero_interval_regions_discard_not_publish,
      ``rust_whitespace_and_line_breaks,
      ``zero_interval_is_not_active,
      ``all_blank_and_zero_interval_discard_not_publish,
      ``whitespace_is_recorded_but_not_rendered] do
    for ax in ← Lean.collectAxioms theoremName do
      unless [``propext, ``Classical.choice, ``Quot.sound].contains ax do
        throwError "Unexpected axiom {ax} in {theoremName}"


end Umayado.Recovery
