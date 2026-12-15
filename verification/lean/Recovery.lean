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

The model fixes the ASR answer per region (the identity hash pins the input,
models, DLL and thread count), treats a boundary match as the equality of the
ordinal, span, pushed sample position and audio hash checked by `Journal::text`,
and assumes `File::sync_all` either leaves the last unsynced frame complete or
tears it off. The bit-level `Boundary::decode` check and torn frame bytes are
covered by Kani and the Rust tests; `verification/README.md` records the alignment.
-/

namespace Umayado.Recovery

abbrev Text := List Char

/-- `str::trim().is_empty()` in the model: every character is whitespace. -/
def trimBlank (text : Text) : Bool :=
  text.all Char.isWhitespace

/-- The line `render_stage` writes: CR and LF become spaces, then the line ends. -/
def renderedLine (text : Text) : Text :=
  text.map fun c => if c = '\n' ∨ c = '\r' then ' ' else c

structure Boundary where
  ordinal : Nat
  start : Nat
  stop : Nat
  pushed : Nat
  audio : Nat
  deriving DecidableEq, Repr

/-- What `Boundary::decode` and `Journal::text` require of a stored boundary. -/
def Boundary.Valid (b : Boundary) : Prop :=
  b.start < b.stop ∧ b.stop ≤ b.pushed

structure Region where
  boundary : Boundary
  text : Text
  deriving Repr

structure Record where
  boundary : Boundary
  text : Text
  deriving DecidableEq, Repr

namespace Region

def toRecord (r : Region) : Record :=
  ⟨r.boundary, r.text⟩

end Region

/-- One record per region, including blank results. -/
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

/-- Transitions mirroring `Journal::text`, `append`, `cut`, `end` and `publish`.
A write is `recognize` followed by `commit` (its `sync_all`); a crash can land
between them, leaving the frame complete or torn. `reopen` cuts a torn tail and
restarts replay from the first region. -/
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
      (houtput : s.output = none) :
      Step regions s
        { s with
            live := true
            torn := false
            cursor := 0
            opened := s.records.length
            synced := s.records.length
            replayed := 0
            asr := 0 }
  | finish (s : State)
      (hlive : s.live = true)
      (hcomplete : s.cursor = regions.length)
      (hsynced : s.synced = s.records.length)
      (hending : ∀ k, s.ending = some k → k = countLines s.records) :
      Step regions s
        { s with ending := some (countLines s.records) }
  | publish (s : State)
      (hlive : s.live = true)
      (hcomplete : s.cursor = regions.length)
      (hending : ∃ k, s.ending = some k ∧ k = countLines s.records)
      (houtput : s.output = none) :
      Step regions s
        { s with live := false, output := some (renderRecords s.records) }

/-- `crashComplete` and `crashTorn` leave the process stopped with the output
untouched. `publish` also clears `live`, but it writes the output first, and
`reopen` starts the process again, so neither of those stalls. -/
def Stalls (s t : State) : Prop :=
  t.live = false ∧ t.output = s.output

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
  ⟨rfl, rfl⟩

/-- The result of `crashTorn` is a step that stalls. -/
theorem crashTorn_stalls (s : State) :
    Stalls s { s with live := false, torn := true, records := s.records.take s.synced } :=
  ⟨rfl, rfl⟩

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
  synced_le_records : s.synced ≤ s.records.length
  opened_le_synced : s.opened ≤ s.synced
  cursor_le_regions : s.cursor ≤ regions.length
  replayed_le_cursor : s.replayed ≤ s.cursor
  /-- Replay consumes exactly the committed prefix that existed at open. -/
  replayed_eq : s.replayed = Nat.min s.cursor s.opened
  /-- Every region taken is either replayed or one ASR call; a committed record
  is never recognised again. -/
  asr_eq : s.asr = s.cursor - s.replayed
  live_cursor_le_records : s.live = true → s.cursor ≤ s.records.length
  live_records_len : s.live = true → s.records.length = s.opened + s.asr
  live_not_torn : s.live = true → s.torn = false
  live_output_none : s.live = true → s.output = none
  ending_synced : ∀ k, s.ending = some k → s.synced = s.records.length
  ending_length : ∀ k, s.ending = some k → s.records.length = regions.length
  ending_sound : ∀ k, s.ending = some k → k = (continuousLines regions).length
  output_matches : ∀ out, s.output = some out → out = continuousLines regions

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
      synced_le_records := by simp [initialState]
      opened_le_synced := by simp [initialState]
      cursor_le_regions := by simp [initialState]
      replayed_le_cursor := by simp [initialState]
      replayed_eq := by simp [initialState]
      asr_eq := by simp [initialState]
      live_cursor_le_records := by intro _; simp [initialState]
      live_records_len := by intro _; simp [initialState]
      live_not_torn := by intro _; rfl
      live_output_none := by intro _; rfl
      ending_synced := by intro k hk; simp [initialState] at hk
      ending_length := by intro k hk; simp [initialState] at hk
      ending_sound := by intro k hk; simp [initialState] at hk
      output_matches := by intro out hout; simp [initialState] at hout }

theorem step_preserves_inv {regions : List Region} {s t : State}
    (hstep : Step regions s t) (hinv : Inv regions s) : Inv regions t := by
  cases hstep with
  | replay rec reg hlive hbefore hrecord hregion hmatch =>
      have hrlen := hinv.records_length_le_regions
      have hmin_old : Nat.min s.cursor s.opened = s.cursor :=
        Nat.min_eq_left (Nat.le_of_lt hbefore)
      have hrep_old : s.replayed = s.cursor := by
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
        Nat.le_trans hrec_new hinv.records_length_le_regions
      refine
        { records_prefix := hinv.records_prefix
          synced_le_records := hinv.synced_le_records
          opened_le_synced := hinv.opened_le_synced
          cursor_le_regions := hcur_new
          replayed_le_cursor := by dsimp only; omega
          replayed_eq := by dsimp only; rw [hmin_new]; omega
          asr_eq := hasr_new
          live_cursor_le_records := by intro _; exact hrec_new
          live_records_len := by intro h; exact hinv.live_records_len h
          live_not_torn := by intro h; exact hinv.live_not_torn h
          live_output_none := by intro h; exact hinv.live_output_none h
          ending_synced := hinv.ending_synced
          ending_length := hinv.ending_length
          ending_sound := hinv.ending_sound
          output_matches := hinv.output_matches }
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
      refine
        { records_prefix := hpre
          synced_le_records := by
            dsimp only
            simp [List.length_append]
            omega
          opened_le_synced := hinv.opened_le_synced
          cursor_le_regions := by dsimp only; omega
          replayed_le_cursor := by dsimp only; omega
          replayed_eq := by dsimp only; rw [hmin_new]; omega
          asr_eq := hasr_new
          live_cursor_le_records := by
            intro _
            simp [List.length_append, hcursor]
          live_records_len := by
            intro h
            have hlenold := hinv.live_records_len h
            simp [List.length_append]
            omega
          live_not_torn := by intro h; exact hinv.live_not_torn h
          live_output_none := by intro h; exact hinv.live_output_none h
          ending_synced := by
            intro k hk
            dsimp only at hk ⊢
            have hkold : s.ending = some k := hk
            have hlenr := hinv.ending_length k hkold
            omega
          ending_length := by
            intro k hk
            dsimp only at hk ⊢
            have hkold : s.ending = some k := hk
            have hlenr := hinv.ending_length k hkold
            omega
          ending_sound := by
            intro k hk
            dsimp only at hk ⊢
            have hkold : s.ending = some k := hk
            have hlenr := hinv.ending_length k hkold
            omega
          output_matches := by
            intro out hout
            have hnone := hinv.live_output_none hlive
            rw [hnone] at hout
            cases hout }
  | commit hlive hsynced =>
      refine
        { records_prefix := hinv.records_prefix
          synced_le_records := by dsimp only; omega
          opened_le_synced := by
            dsimp only
            have h1 := hinv.opened_le_synced
            have h2 := hinv.synced_le_records
            omega
          cursor_le_regions := hinv.cursor_le_regions
          replayed_le_cursor := hinv.replayed_le_cursor
          replayed_eq := hinv.replayed_eq
          asr_eq := hinv.asr_eq
          live_cursor_le_records := hinv.live_cursor_le_records
          live_records_len := hinv.live_records_len
          live_not_torn := hinv.live_not_torn
          live_output_none := hinv.live_output_none
          ending_synced := by intro k _; rfl
          ending_length := hinv.ending_length
          ending_sound := hinv.ending_sound
          output_matches := hinv.output_matches }
  | crashComplete hlive =>
      refine
        { records_prefix := hinv.records_prefix
          synced_le_records := by dsimp only; simp
          opened_le_synced := by
            dsimp only
            have h1 := hinv.opened_le_synced
            have h2 := hinv.synced_le_records
            omega
          cursor_le_regions := hinv.cursor_le_regions
          replayed_le_cursor := hinv.replayed_le_cursor
          replayed_eq := hinv.replayed_eq
          asr_eq := hinv.asr_eq
          live_cursor_le_records := by intro h; cases h
          live_records_len := by intro h; cases h
          live_not_torn := by intro h; cases h
          live_output_none := by intro h; cases h
          ending_synced := by intro k _; rfl
          ending_length := hinv.ending_length
          ending_sound := hinv.ending_sound
          output_matches := by
            intro out hout
            have hnone := hinv.live_output_none hlive
            rw [hnone] at hout
            cases hout }
  | crashTorn hlive hpending =>
      have hpre : s.records.take s.synced <+: continuousRecords regions :=
        List.IsPrefix.trans (List.take_prefix s.synced s.records) hinv.records_prefix
      refine
        { records_prefix := hpre
          synced_le_records := by
            dsimp only
            simp [List.length_take]
            omega
          opened_le_synced := hinv.opened_le_synced
          cursor_le_regions := hinv.cursor_le_regions
          replayed_le_cursor := hinv.replayed_le_cursor
          replayed_eq := hinv.replayed_eq
          asr_eq := hinv.asr_eq
          live_cursor_le_records := by intro h; cases h
          live_records_len := by intro h; cases h
          live_not_torn := by intro h; cases h
          live_output_none := by intro h; cases h
          ending_synced := by
            intro k hk
            dsimp only at hk ⊢
            have h1 := hinv.ending_synced k hk
            omega
          ending_length := by
            intro k hk
            dsimp only at hk ⊢
            have h1 := hinv.ending_synced k hk
            omega
          ending_sound := by
            intro k hk
            dsimp only at hk ⊢
            have h1 := hinv.ending_synced k hk
            omega
          output_matches := by
            intro out hout
            have hnone := hinv.live_output_none hlive
            rw [hnone] at hout
            cases hout }
  | reopen hnotlive houtput =>
      refine
        { records_prefix := hinv.records_prefix
          synced_le_records := by dsimp only; simp
          opened_le_synced := by simp
          cursor_le_regions := by simp
          replayed_le_cursor := by simp
          replayed_eq := by simp
          asr_eq := by simp
          live_cursor_le_records := by intro _; simp
          live_records_len := by intro _; simp
          live_not_torn := by intro _; rfl
          live_output_none := by intro _; exact houtput
          ending_synced := by intro k _; rfl
          ending_length := hinv.ending_length
          ending_sound := hinv.ending_sound
          output_matches := by
            intro out hout
            rw [houtput] at hout
            cases hout }
  | finish hlive hcomplete hsynced hending =>
      have hrecs := records_of_live_complete hinv hlive hcomplete
      have hlen : s.records.length = regions.length := by
        rw [hrecs]
        simp [continuousRecords]
      have hsound : countLines s.records = (continuousLines regions).length := by
        unfold countLines
        rw [hrecs, renderRecords_continuousRecords]
      refine
        { records_prefix := hinv.records_prefix
          synced_le_records := hinv.synced_le_records
          opened_le_synced := hinv.opened_le_synced
          cursor_le_regions := hinv.cursor_le_regions
          replayed_le_cursor := hinv.replayed_le_cursor
          replayed_eq := hinv.replayed_eq
          asr_eq := hinv.asr_eq
          live_cursor_le_records := hinv.live_cursor_le_records
          live_records_len := hinv.live_records_len
          live_not_torn := hinv.live_not_torn
          live_output_none := hinv.live_output_none
          ending_synced := by intro k hk; exact hsynced
          ending_length := by intro k hk; exact hlen
          ending_sound := by
            intro k hk
            cases hk
            exact hsound
          output_matches := by
            intro out hout
            have hnone := hinv.live_output_none hlive
            rw [hnone] at hout
            cases hout }
  | publish hlive hcomplete hending houtput =>
      have hrecs := records_of_live_complete hinv hlive hcomplete
      have hlines : renderRecords s.records = continuousLines regions := by
        rw [hrecs]
        exact renderRecords_continuousRecords regions
      refine
        { records_prefix := hinv.records_prefix
          synced_le_records := hinv.synced_le_records
          opened_le_synced := hinv.opened_le_synced
          cursor_le_regions := hinv.cursor_le_regions
          replayed_le_cursor := hinv.replayed_le_cursor
          replayed_eq := hinv.replayed_eq
          asr_eq := hinv.asr_eq
          live_cursor_le_records := by intro h; cases h
          live_records_len := by intro h; cases h
          live_not_torn := by intro h; cases h
          live_output_none := by intro h; cases h
          ending_synced := hinv.ending_synced
          ending_length := hinv.ending_length
          ending_sound := hinv.ending_sound
          output_matches := by
            intro out hout
            cases hout
            exact hlines }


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
      s.asr = s.cursor - s.replayed := by
  have hi := reachable_inv h
  exact ⟨hi.replayed_eq, hi.asr_eq⟩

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
  (reachable_inv h).ending_sound k hk

/-- A recovered run's published transcript equals the uninterrupted run's
transcript, for any region list and any finite sequence of crashes. -/
theorem completed_transcript_matches_continuous
    {regions : List Region} {s : State} {out : List Text}
    (h : Reachable regions s) (hout : s.output = some out) :
    out = continuousLines regions :=
  (reachable_inv h).output_matches out hout

/-- Looking up a position inside a prefix finds the same element in the whole. -/
theorem isPrefix_getElem? {α : Type} {xs ys : List α} {i : Nat}
    (h : xs <+: ys) (hi : i < xs.length) : xs[i]? = ys[i]? := by
  obtain ⟨suffix, rfl⟩ := h
  rw [List.getElem?_append]
  simp [hi]

def pendingWrites (s : State) : Nat :=
  if s.synced < s.records.length then 1 else 0

def progressMeasure (regions : List Region) (s : State) : Nat :=
  (regions.length - s.cursor) * 2 + pendingWrites s

/-- From a live, unpublished state the run can commit, replay, recognise,
finish and publish without crashing; `progressMeasure` decreases on every
commit, replay and recognition. -/
theorem live_completion_aux (regions : List Region) :
    ∀ (k : Nat) (s : State),
      Reachable regions s →
      s.live = true →
      s.output = none →
      progressMeasure regions s ≤ k →
      ∃ t, Chain (LiveStep regions) s t ∧
        t.output = some (continuousLines regions) := by
  intro k
  induction k using Nat.strongRecOn with
  | ind n ih =>
      intro s hs hlive hout hk
      have hinv := reachable_inv hs
      by_cases hpending : s.synced < s.records.length
      · let t : State := { s with synced := s.records.length }
        have hstep : Step regions s t := Step.commit s hlive (Nat.le_of_lt hpending)
        have hreach : Reachable regions t := Reachable.step hs hstep
        have hliveT : t.live = true := hlive
        have houtT : t.output = none := hout
        have hdec : progressMeasure regions t < progressMeasure regions s := by
          simp [progressMeasure, pendingWrites, hpending, t]
        obtain ⟨u, hchain, houtu⟩ := ih (progressMeasure regions t)
          (Nat.lt_of_lt_of_le hdec hk) t hreach hliveT houtT (Nat.le_refl _)
        exact ⟨u, Chain.step (LiveStep.of_live hstep hliveT) hchain, houtu⟩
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
            have hreach : Reachable regions t := Reachable.step hs hstep
            have hliveT : t.live = true := hlive
            have houtT : t.output = none := hout
            have hdec : progressMeasure regions t < progressMeasure regions s := by
              simp [progressMeasure, pendingWrites, hpending, t]
              omega
            obtain ⟨u, hchain, houtu⟩ := ih (progressMeasure regions t)
              (Nat.lt_of_lt_of_le hdec hk) t hreach hliveT houtT (Nat.le_refl _)
            exact ⟨u, Chain.step (LiveStep.of_live hstep hliveT) hchain, houtu⟩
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
            have hreach : Reachable regions t := Reachable.step hs hstep
            have hliveT : t.live = true := hlive
            have houtT : t.output = none := hout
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
            obtain ⟨u, hchain, houtu⟩ := ih (progressMeasure regions t)
              (Nat.lt_of_lt_of_le hdec hk) t hreach hliveT houtT (Nat.le_refl _)
            exact ⟨u, Chain.step (LiveStep.of_live hstep hliveT) hchain, houtu⟩
        · have hcomplete : s.cursor = regions.length := by
            have hle := hinv.cursor_le_regions
            omega
          have hrecs := records_of_live_complete hinv hlive hcomplete
          have hcount : countLines s.records = (continuousLines regions).length := by
            unfold countLines
            rw [hrecs, renderRecords_continuousRecords]
          have hending : ∀ k, s.ending = some k → k = countLines s.records := by
            intro k hk
            have hkref := hinv.ending_sound k hk
            omega
          let t1 : State := { s with ending := some (countLines s.records) }
          have hstep1 : Step regions s t1 :=
            Step.finish s hlive hcomplete hsynced_eq hending
          have hlive1 : t1.live = true := hlive
          have hout1 : t1.output = none := hout
          have hending1 : ∃ k, t1.ending = some k ∧ k = countLines t1.records := by
            refine ⟨countLines s.records, ?_, ?_⟩
            · simp [t1]
            · simp [t1]
          have hlines : renderRecords t1.records = continuousLines regions := by
            change renderRecords s.records = continuousLines regions
            rw [hrecs]
            exact renderRecords_continuousRecords regions
          let t2 : State :=
            { t1 with live := false, output := some (renderRecords t1.records) }
          have hstep2 : Step regions t1 t2 :=
            Step.publish t1 hlive1 hcomplete hending1 hout1
          have hpublish : LiveStep regions t1 t2 :=
            ⟨hstep2, by simp [Stalls, t2, hout1]⟩
          refine
            ⟨t2, Chain.step (LiveStep.of_live hstep1 hlive1)
              (Chain.step hpublish (Chain.refl t2)), ?_⟩
          change some (renderRecords t1.records) = some (continuousLines regions)
          rw [hlines]

/-- From any reachable state a finite path of steps publishes the uninterrupted
transcript, and no step on that path is a crash: a recovered run never needs a
second crash to finish. -/
theorem recovery_completes (regions : List Region) (s : State)
    (hs : Reachable regions s) :
    ∃ t, Chain (LiveStep regions) s t ∧ Reachable regions t ∧
      t.output = some (continuousLines regions) := by
  by_cases houtsome : ∃ out, s.output = some out
  · obtain ⟨out, hout⟩ := houtsome
    have hmatch := completed_transcript_matches_continuous hs hout
    exact ⟨s, Chain.refl s, hs, by rw [hout, hmatch]⟩
  · have houtput_none : s.output = none := by
      cases h : s.output with
      | none => rfl
      | some out => exact absurd ⟨out, h⟩ houtsome
    by_cases hlive : s.live = true
    · obtain ⟨t, hchain, houtt⟩ := live_completion_aux regions
        (progressMeasure regions s) s hs hlive houtput_none (Nat.le_refl _)
      exact ⟨t, hchain, reachable_of_chain hs (chain_liveStep_is_step hchain), houtt⟩
    · have hnotlive : s.live = false := by
        cases h : s.live <;> simp_all
      let t : State :=
        { s with
            live := true
            torn := false
            cursor := 0
            opened := s.records.length
            synced := s.records.length
            replayed := 0
            asr := 0 }
      have hstep : Step regions s t := Step.reopen s hnotlive houtput_none
      have hreopen : LiveStep regions s t := ⟨hstep, by simp [Stalls, t]⟩
      have hreach : Reachable regions t := Reachable.step hs hstep
      have hliveT : t.live = true := rfl
      have houtT : t.output = none := houtput_none
      obtain ⟨u, hchain, houtu⟩ :=
        live_completion_aux regions (progressMeasure regions t) t hreach hliveT
          houtT (Nat.le_refl _)
      have hpath : Chain (LiveStep regions) s u := Chain.step hreopen hchain
      exact ⟨u, hpath, reachable_of_chain hs (chain_liveStep_is_step hpath), houtu⟩

private def sampleBoundary (ordinal : Nat) : Boundary :=
  { ordinal := ordinal
    start := ordinal * 16_000 + 1_000
    stop := ordinal * 16_000 + 3_000
    pushed := (ordinal + 1) * 16_000
    audio := ordinal }

private def blankRegion : Region :=
  { boundary := sampleBoundary 0, text := [' ', '\n'] }

private def speechRegion : Region :=
  { boundary := sampleBoundary 1, text := ['a', '\n', 'b'] }

/-- Rust's `str::trim` treats Unicode `White_Space`, including the ideographic
space U+3000, as blank and not U+200B, and `replace(['\n', '\r'], " ")` maps
each CR and LF to one space. -/
theorem rust_whitespace_and_line_breaks :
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

run_cmd do
  for theoremName in [``records_are_prefix, ``replay_skips_recognition,
      ``asr_calls_only_for_uncommitted, ``completion_replay_count,
      ``completed_records_are_continuous, ``ending_counts_lines,
      ``completed_transcript_matches_continuous,
      ``reachable_iff_chain, ``chain_liveStep_is_step, ``crashComplete_stalls,
      ``crashTorn_stalls, ``crash_not_liveStep,
      ``recovery_completes, ``whitespace_is_recorded_but_not_rendered] do
    for ax in ← Lean.collectAxioms theoremName do
      unless [``propext, ``Classical.choice, ``Quot.sound].contains ax do
        throwError "Unexpected axiom {ax} in {theoremName}"


end Umayado.Recovery
