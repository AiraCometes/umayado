set_option autoImplicit false

/-!
`src/speakers.rs` and the journal of `src/resume.rs` that feeds it.

The first part follows `ranked`: speakers are told apart by when they speak, so
the model's own numbers never reach the transcript. `before` stands for the
order Rust puts the sorted histories in. Speakers with equal histories share a
rank here, where Rust gives them neighbouring ranks and sorts the turns again;
the property test `renumbering_the_models_speakers_changes_no_line` covers them.
-/

namespace Umayado.Diarization

structure Turn where
  start : Nat
  stop : Nat
  speaker : Nat
  deriving DecidableEq, Repr

def Turn.rename (σ : Nat → Nat) (t : Turn) : Turn :=
  { t with speaker := σ t.speaker }

abbrev History := List (Nat × Nat)

def history (turns : List Turn) (speaker : Nat) : History :=
  (turns.filter fun t => decide (t.speaker = speaker)).map fun t => (t.start, t.stop)

def distinct : List Nat → List Nat
  | [] => []
  | x :: xs => x :: (distinct xs).filter fun y => decide (y ≠ x)

def speakers (turns : List Turn) : List Nat :=
  distinct (turns.map Turn.speaker)

def rank (before : History → History → Bool) (turns : List Turn) (speaker : Nat) : Nat :=
  ((speakers turns).filter fun other => before (history turns other) (history turns speaker)).length

def ranked (before : History → History → Bool) (turns : List Turn) : List Turn :=
  turns.map fun t => { t with speaker := rank before turns t.speaker }

def Injective (σ : Nat → Nat) : Prop := ∀ a b, σ a = σ b → a = b

theorem history_rename {σ : Nat → Nat} (inj : Injective σ) (turns : List Turn) (s : Nat) :
    history (turns.map (Turn.rename σ)) (σ s) = history turns s := by
  induction turns with
  | nil => rfl
  | cons t ts ih =>
    unfold history at ih ⊢
    by_cases h : t.speaker = s
    · have h' : (Turn.rename σ t).speaker = σ s := by simp [Turn.rename, h]
      simp only [List.map_cons, List.filter_cons, h, h', decide_true, ite_true, ih]
      rfl
    · have h' : (Turn.rename σ t).speaker ≠ σ s := fun e => h (inj _ _ e)
      simpa [List.filter_cons, h, h'] using ih

theorem distinct_map {σ : Nat → Nat} (inj : Injective σ) (l : List Nat) :
    distinct (l.map σ) = (distinct l).map σ := by
  induction l with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.map_cons, distinct, ih, List.filter_map]
    congr 2
    apply List.filter_congr
    intro y _
    simp only [Function.comp_apply, decide_eq_decide]
    exact ⟨fun h e => h (congrArg σ e), fun h e => h (inj _ _ e)⟩

theorem rank_rename {σ : Nat → Nat} (inj : Injective σ) (before : History → History → Bool)
    (turns : List Turn) (s : Nat) :
    rank before (turns.map (Turn.rename σ)) (σ s) = rank before turns s := by
  have names : speakers (turns.map (Turn.rename σ)) = (speakers turns).map σ := by
    unfold speakers
    rw [← distinct_map inj]
    simp [Turn.rename, Function.comp_def]
  unfold rank
  rw [names, List.filter_map, List.length_map]
  congr 1
  apply List.filter_congr
  intro other _
  simp [history_rename inj]

theorem ranked_rename {σ : Nat → Nat} (inj : Injective σ) (before : History → History → Bool)
    (turns : List Turn) :
    ranked before (turns.map (Turn.rename σ)) = ranked before turns := by
  unfold ranked
  rw [List.map_map]
  apply List.map_congr_left
  intro t _
  have h := rank_rename inj before turns t.speaker
  simp only [Function.comp_apply, Turn.rename] at h ⊢
  rw [← h]

theorem mem_distinct {x : Nat} {l : List Nat} (h : x ∈ l) : x ∈ distinct l := by
  induction l with
  | nil => cases h
  | cons y ys ih =>
    by_cases e : x = y
    · simp [distinct, e]
    · have : x ∈ ys := by simpa [e] using h
      simp [distinct, e, ih this]

theorem length_filter_lt {p q : Nat → Bool} {x : Nat} (sub : ∀ y, p y = true → q y = true)
    (hq : q x = true) (hp : p x = false) :
    ∀ {l : List Nat}, x ∈ l → (l.filter p).length < (l.filter q).length := by
  have le : ∀ l : List Nat, (l.filter p).length ≤ (l.filter q).length := by
    intro l
    simpa [List.countP_eq_length_filter] using List.countP_mono_left (l := l) fun y _ h => sub y h
  intro l
  induction l with
  | nil => intro h; cases h
  | cons y ys ih =>
    intro h
    by_cases e : x = y
    · subst e
      have := le ys
      simp [hq, hp]
      omega
    · have rest := ih (by simpa [e] using h)
      cases hy : p y with
      | true => simp [hy, sub y hy]; exact rest
      | false =>
        cases hy' : q y with
        | true => simp [hy, hy']; omega
        | false => simpa [List.filter_cons, hy, hy'] using rest

/-- Ranking never gives two people one number when they ever speak apart. -/
theorem different_speakers_keep_different_ranks {before : History → History → Bool}
    (irrefl : ∀ h, before h h = false)
    (trans : ∀ a b c, before a b = true → before b c = true → before a c = true)
    {turns : List Turn} {t u : Turn} (ht : t ∈ turns)
    (order : before (history turns t.speaker) (history turns u.speaker) = true) :
    rank before turns t.speaker < rank before turns u.speaker :=
  length_filter_lt (fun _ h => trans _ _ _ h order) order (irrefl _)
    (mem_distinct (List.mem_map_of_mem ht))

/-! The numbers `Labels::number` shows, given in the order the lines name people. -/

def name (named : List Nat) (speaker : Nat) : List Nat :=
  if speaker ∈ named then named else named ++ [speaker]

def number (named : List Nat) (speaker : Nat) : Nat := named.idxOf speaker + 1

theorem a_new_speaker_gets_the_next_number {named : List Nat} {s : Nat} (new : s ∉ named) :
    number (name named s) s = named.length + 1 := by
  simp [number, name, new, List.idxOf_append]

theorem a_number_never_changes {named : List Nat} {s : Nat} (known : s ∈ named) (later : Nat) :
    number (name named later) s = number named s := by
  unfold number name
  split
  · rfl
  · simp [List.idxOf_append, known]

theorem a_number_never_changes_in_any_later_line {named : List Nat} {s : Nat} (known : s ∈ named)
    (later : List Nat) : number (later.foldl name named) s = number named s := by
  induction later generalizing named with
  | nil => rfl
  | cons t ts ih =>
    have still : s ∈ name named t := by
      unfold name
      split <;> simp [known]
    rw [List.foldl_cons, ih still, a_number_never_changes known]

theorem idxOf_get {l : List Nat} {s : Nat} (h : s ∈ l) : l[l.idxOf s]? = some s := by
  induction l with
  | nil => cases h
  | cons x xs ih =>
    by_cases e : x = s
    · simp [e]
    · have : s ∈ xs := by
        rcases List.mem_cons.mp h with rfl | h
        · exact absurd rfl e
        · exact h
      simp [List.idxOf_cons, e, ih this]

theorem two_speakers_never_share_a_number {named : List Nat} {a b : Nat} (ha : a ∈ named)
    (hb : b ∈ named) (same : number named a = number named b) : a = b := by
  have index : named.idxOf a = named.idxOf b := by unfold number at same; omega
  have ga := idxOf_get ha
  rw [index, idxOf_get hb] at ga
  exact (Option.some.inj ga).symm

/-! How `voice` decides a sentence, given who speaks in each of its samples. -/

inductive Voice where
  | one (speaker : Nat)
  | several (speakers : List Nat)
  | unknown
  deriving DecidableEq, Repr

def covered (samples : List (List Nat)) : Nat := samples.countP fun s => decide (1 ≤ s.length)
def overlapped (samples : List (List Nat)) : Nat := samples.countP fun s => decide (2 ≤ s.length)
def talk (samples : List (List Nat)) (a : Nat) : Nat := samples.countP fun s => decide (a ∈ s)
def shared (samples : List (List Nat)) (a : Nat) : Nat :=
  samples.countP fun s => decide (a ∈ s ∧ 2 ≤ s.length)

def voice (among : List Nat) (samples : List (List Nat)) : Voice :=
  if covered samples = 0 ∨ covered samples * 100 < samples.length * 50 then .unknown
  else if covered samples * 20 ≤ overlapped samples * 100 then
    let together := among.filter fun a =>
      decide (overlapped samples * 10 ≤ shared samples a * 100)
    if 1 < together.length then .several together else .unknown
  else
    match among.find? fun a => decide (covered samples * 80 ≤ talk samples a * 100) with
    | some a => .one a
    | none => .unknown

theorem two_members {a b : Nat} {s : List Nat} (ne : a ≠ b) (ha : a ∈ s) (hb : b ∈ s) :
    2 ≤ s.length := by
  match s with
  | [] => cases ha
  | [x] => simp at ha hb; omega
  | _ :: _ :: _ => simp

theorem talk_of_two {a b : Nat} (ne : a ≠ b) (samples : List (List Nat)) :
    talk samples a + talk samples b ≤ covered samples + overlapped samples := by
  induction samples with
  | nil => simp [talk, covered, overlapped]
  | cons s rest ih =>
    unfold talk covered overlapped at ih ⊢
    simp only [List.countP_cons, decide_eq_true_eq]
    by_cases ha : a ∈ s <;> by_cases hb : b ∈ s
    · have := two_members ne ha hb
      have one : 1 ≤ s.length := by omega
      simp only [ha, hb, this, one, ite_true]
      omega
    · have one : 1 ≤ s.length := List.length_pos_of_mem ha
      simp only [ha, hb, one, ite_true, ite_false]
      omega
    · have one : 1 ≤ s.length := List.length_pos_of_mem hb
      simp only [ha, hb, one, ite_true, ite_false]
      omega
    · simp only [ha, hb, ite_false]
      omega

/-- Without an overlap, at most one person holds a sentence. -/
theorem only_one_speaker_dominates {samples : List (List Nat)} {a b : Nat}
    (apart : ¬covered samples * 20 ≤ overlapped samples * 100)
    (ha : covered samples * 80 ≤ talk samples a * 100)
    (hb : covered samples * 80 ≤ talk samples b * 100) : a = b := by
  by_cases e : a = b
  · exact e
  · have := talk_of_two e samples
    omega

/-- A sentence given to one person does not depend on who was looked at first. -/
theorem one_voice_does_not_depend_on_the_order {among others : List Nat}
    {samples : List (List Nat)} (same : ∀ a, a ∈ among ↔ a ∈ others) {a : Nat}
    (h : voice among samples = .one a) : voice others samples = .one a := by
  unfold voice at h ⊢
  split at h
  · cases h
  · rename_i dense
    rw [ite_eq_right dense]
    split at h
    · dsimp only at h
      split at h <;> cases h
    · rename_i apart
      rw [ite_eq_right apart]
      split at h
      · rename_i x found
        cases h
        have mem := (same a).mp (List.mem_of_find?_eq_some found)
        have holds := List.find?_some found
        simp only [decide_eq_true_eq] at holds
        cases other : others.find? fun b =>
            decide (covered samples * 80 ≤ talk samples b * 100) with
        | none =>
          have := List.find?_eq_none.mp other a mem
          simp [holds] at this
        | some b =>
          have hb := List.find?_some other
          simp only [decide_eq_true_eq] at hb
          rw [only_one_speaker_dominates apart holds hb]
      · cases h

theorem an_overlap_names_at_least_two {among : List Nat} {samples : List (List Nat)}
    {names : List Nat} (h : voice among samples = .several names) : 2 ≤ names.length := by
  unfold voice at h
  split at h
  · cases h
  · split at h
    · dsimp only at h
      split at h
      · cases h; omega
      · cases h
    · split at h <;> cases h

theorem silence_names_nobody (among : List Nat) (n : Nat) :
    voice among (List.replicate n []) = .unknown := by
  simp [voice, covered, List.countP_replicate]

/-! The journal holds turns and regions in the one order the run met them in. -/

inductive Event where
  | turn (t : Turn)
  | region (boundary : Nat) (text : List Char)
  deriving DecidableEq, Repr

/-- The events left to write once every saved one was met again, or `none` when
the run met something else. -/
def replay : List Event → List Event → Option (List Event)
  | [], events => some events
  | _ :: _, [] => none
  | s :: saved, e :: events => if s = e then replay saved events else none

theorem replay_eq_some {saved events rest : List Event} :
    replay saved events = some rest ↔ saved ++ rest = events := by
  induction saved generalizing events with
  | nil => simp [replay, eq_comm]
  | cons s saved ih =>
    cases events with
    | nil => simp [replay]
    | cons e events =>
      by_cases h : s = e
      · simp [replay, h, ih]
      · simp [replay, h]

/-- Every journal that runs, stopped anywhere, and crashes, losing any tail, can
leave. -/
inductive Saved (events : List Event) : List Event → Prop where
  | fresh : Saved events []
  | run {saved rest : List Event} (before : Saved events saved)
      (met : replay saved events = some rest) (written : Nat) :
      Saved events (saved ++ rest.take written)
  | crash {saved : List Event} (before : Saved events saved) (kept : Nat) :
      Saved events (saved.take kept)

theorem saved_is_a_prefix {events saved : List Event} (h : Saved events saved) :
    saved <+: events := by
  induction h with
  | fresh => exact List.nil_prefix
  | run _ met written _ =>
    rw [← replay_eq_some.mp met]
    exact (List.prefix_append_right_inj _).mpr (List.take_prefix _ _)
  | crash _ kept ih => exact (List.take_prefix _ _).trans ih

theorem the_same_run_is_never_refused {events saved : List Event} (h : Saved events saved) :
    ∃ rest, replay saved events = some rest := by
  obtain ⟨rest, h⟩ := saved_is_a_prefix h
  exact ⟨rest, replay_eq_some.mpr h⟩

theorem another_diarization_is_refused {saved events : List Event}
    (other : ¬saved <+: events) : replay saved events = none := by
  cases h : replay saved events with
  | none => rfl
  | some rest => exact absurd ⟨rest, replay_eq_some.mp h⟩ other

def Event.isRegion : Event → Bool
  | .turn _ => false
  | .region _ _ => true

theorem the_asr_runs_only_for_unsaved_regions {saved events rest : List Event}
    (met : replay saved events = some rest) :
    rest.countP Event.isRegion = events.countP Event.isRegion - saved.countP Event.isRegion := by
  rw [← replay_eq_some.mp met, List.countP_append]
  omega

def turnsOf (events : List Event) : List Turn :=
  events.filterMap fun
    | .turn t => some t
    | .region _ _ => none

def regionsOf (events : List Event) : List (Nat × List Char) :=
  events.filterMap fun
    | .turn _ => none
    | .region boundary text => some (boundary, text)

/-- The lines are some function of the ranked turns and the saved texts. -/
def transcript {Lines : Type} (before : History → History → Bool)
    (lines : List Turn → List (Nat × List Char) → Lines) (events : List Event) : Lines :=
  lines (ranked before (turnsOf events)) (regionsOf events)

theorem a_finished_journal_gives_the_uninterrupted_transcript {Lines : Type}
    {before : History → History → Bool}
    {lines : List Turn → List (Nat × List Char) → Lines} {events saved : List Event}
    (finished : replay saved events = some []) :
    transcript before lines saved = transcript before lines events := by
  have := replay_eq_some.mp finished
  rw [List.append_nil] at this
  rw [this]

def Event.rename (σ : Nat → Nat) : Event → Event
  | .turn t => .turn (t.rename σ)
  | .region boundary text => .region boundary text

theorem renumbering_the_speakers_changes_no_transcript {Lines : Type} {σ : Nat → Nat}
    (inj : Injective σ) (before : History → History → Bool)
    (lines : List Turn → List (Nat × List Char) → Lines) (events : List Event) :
    transcript before lines (events.map (Event.rename σ)) = transcript before lines events := by
  have turns : turnsOf (events.map (Event.rename σ)) =
      (turnsOf events).map (Turn.rename σ) := by
    induction events with
    | nil => rfl
    | cons e es ih =>
      unfold turnsOf at ih ⊢
      cases e <;> simp [Event.rename, ih]
  have regions : regionsOf (events.map (Event.rename σ)) = regionsOf events := by
    clear turns
    induction events with
    | nil => rfl
    | cons e es ih =>
      unfold regionsOf at ih ⊢
      cases e <;> simp [Event.rename]
      all_goals simpa using ih
  unfold transcript
  rw [turns, regions, ranked_rename inj]

end Umayado.Diarization
