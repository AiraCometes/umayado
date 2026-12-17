set_option autoImplicit false

namespace Umayado.ModelSelection

inductive Fit where
  | no
  | short
  | whole
  deriving DecidableEq, Repr

inductive Task where
  | recognition
  | detection
  | diarization
  | other
  deriving DecidableEq, Repr

structure Model where
  id : Nat
  shortenedIds : List Nat
  task : Task
  content : Nat
  readable : Bool
  path : Nat
  deriving DecidableEq, Repr

structure Selector where
  name : Nat
  content : Option Nat
  deriving DecidableEq, Repr

def Model.fit (m : Model) (name : Nat) : Fit :=
  if m.id = name then .whole else if name ∈ m.shortenedIds then .short else .no

inductive Refusal where
  | unknown
  | wrongTask
  | ambiguous
  | otherContent
  | unreadable
  deriving DecidableEq, Repr

def named (models : List Model) (name : Nat) (task : Task) (fit : Fit) : List Model :=
  models.filter fun m => decide (m.fit name = fit ∧ m.task = task)

def closest (models : List Model) (name : Nat) (task : Task) : List Model :=
  if named models name task .whole = [] then named models name task .short
  else named models name task .whole

def hasUnreadable (models : List Model) : Bool :=
  models.any fun m => m.readable = false

def oneContent (wanted : Option Nat) (first : Model) (rest : List Model) :
    Except Refusal Model :=
  match wanted with
  | some wanted =>
      match (first :: rest).find? (fun m => m.readable && m.content == wanted) with
      | some m => .ok m
      | none =>
          if hasUnreadable (first :: rest) then .error .unreadable
          else .error .otherContent
  | none =>
      if hasUnreadable (first :: rest) then .error .unreadable
      else if ∀ m ∈ rest, m.content = first.content then .ok first else .error .ambiguous

def choose (models : List Model) (selector : Selector) (task : Task) : Except Refusal Model :=
  match closest models selector.name task with
  | [] =>
      if ∃ m ∈ models, m.fit selector.name ≠ .no then .error .wrongTask else .error .unknown
  | first :: rest => oneContent selector.content first rest

theorem mem_closest {models : List Model} {name : Nat} {task : Task} {m : Model}
    (h : m ∈ closest models name task) :
    m ∈ models ∧ m.task = task ∧ m.fit name ≠ .no := by
  unfold closest at h
  split at h <;> simp [named] at h <;> simp [h]

theorem choose_ok {models : List Model} {selector : Selector} {task : Task} {m : Model}
    (h : choose models selector task = .ok m) :
    ∃ first rest, closest models selector.name task = first :: rest ∧
      oneContent selector.content first rest = .ok m := by
  unfold choose at h
  cases found : closest models selector.name task with
  | nil => rw [found] at h; dsimp only at h; split at h <;> cases h
  | cons first rest => rw [found] at h; exact ⟨first, rest, rfl, h⟩

theorem oneContent_mem {wanted : Option Nat} {first : Model} {rest : List Model} {m : Model}
    (h : oneContent wanted first rest = .ok m) : m ∈ first :: rest := by
  unfold oneContent at h
  cases wanted with
  | none =>
    dsimp only at h
    by_cases unreadable : hasUnreadable (first :: rest) = true
    · rw [ite_eq_left unreadable] at h
      cases h
    · rw [ite_eq_right unreadable] at h
      by_cases same : ∀ m ∈ rest, m.content = first.content
      · rw [ite_eq_left same] at h
        cases h; simp
      · rw [ite_eq_right same] at h
        cases h
  | some wanted =>
    dsimp only at h
    cases found : (first :: rest).find? (fun m => m.readable && m.content == wanted) with
    | none =>
      rw [found] at h
      by_cases unreadable : hasUnreadable (first :: rest) = true
      · rw [ite_eq_left unreadable] at h; cases h
      · rw [ite_eq_right unreadable] at h; cases h
    | some x =>
      rw [found] at h
      cases h
      exact List.mem_of_find?_eq_some found

theorem oneContent_ok_readable {wanted : Option Nat} {first : Model} {rest : List Model}
    {m : Model} (h : oneContent wanted first rest = .ok m) : m.readable = true := by
  unfold oneContent at h
  cases wanted with
  | none =>
    dsimp only at h
    by_cases unreadable : hasUnreadable (first :: rest) = true
    · rw [ite_eq_left unreadable] at h; cases h
    · rw [ite_eq_right unreadable] at h
      by_cases same : ∀ m ∈ rest, m.content = first.content
      · rw [ite_eq_left same] at h
        have readable : ∀ x ∈ first :: rest, x.readable = true := by
          intro x hx
          cases hr : x.readable with
          | true => rfl
          | false =>
            exfalso
            apply unreadable
            rw [hasUnreadable]
            exact List.any_eq_true.mpr ⟨x, hx, by simp [hr]⟩
        cases h
        exact readable first (by simp)
      · rw [ite_eq_right same] at h; cases h
  | some wanted =>
    dsimp only at h
    cases found : (first :: rest).find? (fun m => m.readable && m.content == wanted) with
    | none =>
      rw [found] at h
      by_cases unreadable : hasUnreadable (first :: rest) = true
      · rw [ite_eq_left unreadable] at h; cases h
      · rw [ite_eq_right unreadable] at h; cases h
    | some x =>
      rw [found] at h
      cases h
      have hx := List.find?_some found
      simp at hx
      exact hx.1

theorem chosen_mem {models : List Model} {selector : Selector} {task : Task} {m : Model}
    (h : choose models selector task = .ok m) : m ∈ closest models selector.name task := by
  obtain ⟨first, rest, found, one⟩ := choose_ok h
  rw [found]
  exact oneContent_mem one

theorem chosen_fits {models : List Model} {selector : Selector} {task : Task} {m : Model}
    (h : choose models selector task = .ok m) :
    m ∈ models ∧ m.task = task ∧ m.fit selector.name ≠ .no :=
  mem_closest (chosen_mem h)

theorem chosen_has_wanted_content {models : List Model} {name wanted : Nat} {task : Task}
    {m : Model} (h : choose models ⟨name, some wanted⟩ task = .ok m) : m.content = wanted := by
  obtain ⟨first, rest, _, one⟩ := choose_ok h
  unfold oneContent at one
  dsimp only at one
  cases found : (first :: rest).find? (fun m => m.readable && m.content == wanted) with
  | none =>
    rw [found] at one
    by_cases unreadable : hasUnreadable (first :: rest) = true
    · rw [ite_eq_left unreadable] at one; cases one
    · rw [ite_eq_right unreadable] at one; cases one
  | some x =>
    rw [found] at one
    cases one
    have hx := List.find?_some found
    simp at hx
    exact hx.2

theorem chosen_is_readable {models : List Model} {selector : Selector} {task : Task}
    {m : Model} (h : choose models selector task = .ok m) : m.readable = true := by
  obtain ⟨first, rest, _, one⟩ := choose_ok h
  exact oneContent_ok_readable one

theorem wanted_match_is_chosen {wanted : Nat} {first : Model} {rest : List Model} {m : Model}
    (mem : m ∈ first :: rest) (readable : m.readable = true) (content : m.content = wanted) :
    ∃ chosen, oneContent (some wanted) first rest = .ok chosen ∧
      chosen.readable = true ∧ chosen.content = wanted := by
  have found_exists : ∃ x, x ∈ first :: rest ∧
      (fun x => x.readable && x.content == wanted) x = true :=
    ⟨m, mem, by simp [readable, content]⟩
  have hsome : ((first :: rest).find? (fun x => x.readable && x.content == wanted)).isSome =
      true := List.find?_isSome.mpr found_exists
  unfold oneContent
  dsimp only
  cases found : (first :: rest).find? (fun x => x.readable && x.content == wanted) with
  | none =>
    rw [found] at hsome
    cases hsome
  | some x =>
    dsimp only
    have hx := List.find?_some found
    simp at hx
    exact ⟨x, rfl, hx.1, hx.2⟩

theorem wanted_absent_reports_unreadable {wanted : Nat} {first : Model} {rest : List Model}
    (unreadable : hasUnreadable (first :: rest) = true)
    (absent : ∀ x ∈ first :: rest, x.readable = true → x.content ≠ wanted) :
    oneContent (some wanted) first rest = .error .unreadable := by
  unfold oneContent
  dsimp only
  have nofind : (first :: rest).find? (fun m => m.readable && m.content == wanted) = none := by
    apply List.find?_eq_none.mpr
    intro x hx
    have hx' := absent x hx
    intro hp
    simp at hp
    exact hx' hp.1 hp.2
  rw [nofind]
  rw [ite_eq_left unreadable]

theorem hashless_refuses_unreadable {first : Model} {rest : List Model}
    (unreadable : hasUnreadable (first :: rest) = true) :
    oneContent none first rest = .error .unreadable := by
  unfold oneContent
  dsimp only
  rw [ite_eq_left unreadable]

theorem chosen_is_the_only_content {models : List Model} {name : Nat} {task : Task} {m : Model}
    (h : choose models ⟨name, none⟩ task = .ok m) :
    ∀ other ∈ closest models name task, other.readable = true ∧ other.content = m.content := by
  obtain ⟨first, rest, found, one⟩ := choose_ok h
  unfold oneContent at one
  dsimp only at one
  by_cases unreadable : hasUnreadable (first :: rest) = true
  · rw [ite_eq_left unreadable] at one
    cases one
  · rw [ite_eq_right unreadable] at one
    by_cases same : ∀ x ∈ rest, x.content = first.content
    · rw [ite_eq_left same] at one
      cases one
      intro other mem
      rw [found] at mem
      have readable : ∀ x ∈ m :: rest, x.readable = true := by
        intro x hx
        cases hr : x.readable with
        | true => rfl
        | false =>
          exfalso
          apply unreadable
          rw [hasUnreadable]
          exact List.any_eq_true.mpr ⟨x, hx, by simp [hr]⟩
      rcases List.mem_cons.mp mem with rfl | mem
      · exact ⟨readable other (by simp), rfl⟩
      · exact ⟨readable other (by simp [mem]), same other mem⟩
    · rw [ite_eq_right same] at one
      cases one

theorem mem_closest_congr {models others : List Model} (same : ∀ x, x ∈ models ↔ x ∈ others)
    (name : Nat) (task : Task) (x : Model) :
    x ∈ closest models name task ↔ x ∈ closest others name task := by
  have named_same (fit : Fit) (x : Model) :
      x ∈ named models name task fit ↔ x ∈ named others name task fit := by
    simp [named, same]
  have empty : named models name task .whole = [] ↔ named others name task .whole = [] := by
    simp only [List.eq_nil_iff_forall_not_mem, named_same]
  unfold closest
  by_cases e : named models name task .whole = []
  · rw [ite_eq_left e, ite_eq_left (empty.mp e)]; exact named_same _ x
  · rw [ite_eq_right e, ite_eq_right (fun e' => e (empty.mpr e'))]; exact named_same _ x

theorem order_does_not_matter {models others : List Model} {name : Nat} {task : Task}
    {m n : Model} (same : ∀ x, x ∈ models ↔ x ∈ others)
    (hm : choose models ⟨name, none⟩ task = .ok m)
    (hn : choose others ⟨name, none⟩ task = .ok n) : m.content = n.content :=
  (chosen_is_the_only_content hm n
    ((mem_closest_congr same name task n).mpr (chosen_mem hn))).2.symm

theorem listed_id_is_choosable {models : List Model} {m : Model} (mem : m ∈ models)
    (alone : ∀ x ∈ models, x.id = m.id → x.task = m.task →
      x.readable = true ∧ x.content = m.content) :
    ∃ chosen, choose models ⟨m.id, none⟩ m.task = .ok chosen ∧ chosen.content = m.content := by
  have whole : ∀ x ∈ named models m.id m.task .whole,
      x.readable = true ∧ x.content = m.content := by
    intro x h
    simp only [named, List.mem_filter, decide_eq_true_eq] at h
    obtain ⟨inside, fit, task⟩ := h
    refine alone x inside ?_ task
    unfold Model.fit at fit
    split at fit
    · assumption
    · split at fit <;> cases fit
  have here : m ∈ named models m.id m.task .whole := by simp [named, mem, Model.fit]
  have some : named models m.id m.task .whole ≠ [] := List.ne_nil_of_mem here
  unfold choose closest
  dsimp only
  rw [ite_eq_right some]
  cases found : named models m.id m.task .whole with
  | nil => exact absurd found some
  | cons first rest =>
    rw [found] at whole
    have noUnreadable : ¬hasUnreadable (first :: rest) = true := by
      intro h
      rcases List.any_eq_true.mp h with ⟨x, hx, hxr⟩
      have xw := whole x hx
      rw [xw.1] at hxr
      cases hxr
    have same : ∀ x ∈ rest, x.content = first.content := fun x hx => by
      have xw := whole x (by simp [hx])
      have fw := whole first (by simp)
      exact xw.2.trans fw.2.symm
    refine ⟨first, ?_, (whole first (by simp)).2⟩
    unfold oneContent
    dsimp only
    rw [ite_eq_right noUnreadable, ite_eq_left same]

def moved (to : Model → Nat) (m : Model) : Model := { m with path := to m }

theorem hasUnreadable_map (models : List Model) (to : Model → Nat) :
    hasUnreadable (models.map (moved to)) = hasUnreadable models := by
  induction models with
  | nil => rfl
  | cons first rest ih =>
    simp only [hasUnreadable, List.map_cons, List.any_cons, moved] at *
    rw [ih]

theorem moving_keeps_the_content (models : List Model) (selector : Selector) (task : Task)
    (to : Model → Nat) :
    (choose (models.map (moved to)) selector task).map Model.content =
      (choose models selector task).map Model.content := by
  have any : (∃ m ∈ models.map (moved to), m.fit selector.name ≠ .no) ↔
      ∃ m ∈ models, m.fit selector.name ≠ .no := by
    constructor
    · intro ⟨_, mem, h⟩
      obtain ⟨m, inside, rfl⟩ := List.mem_map.mp mem
      exact ⟨m, inside, h⟩
    · intro ⟨m, mem, h⟩
      exact ⟨moved to m, List.mem_map_of_mem mem, h⟩
  have named_moved (f : Fit) : named (models.map (moved to)) selector.name task f =
      (named models selector.name task f).map (moved to) := by
    simp only [named, List.filter_map]
    rfl
  have closest_moved : closest (models.map (moved to)) selector.name task =
      (closest models selector.name task).map (moved to) := by
    unfold closest
    rw [named_moved, named_moved]
    by_cases e : named models selector.name task .whole = [] <;> simp [e]
  unfold choose
  rw [closest_moved]
  cases closest models selector.name task with
  | nil => simp only [List.map_nil, any]
  | cons first rest =>
    simp only [List.map_cons, oneContent]
    have unreadable : hasUnreadable (moved to first :: rest.map (moved to)) =
        hasUnreadable (first :: rest) := by
      simpa [List.map_cons] using hasUnreadable_map (first :: rest) to
    cases selector.content with
    | none =>
      dsimp only
      rw [unreadable]
      by_cases u : hasUnreadable (first :: rest) = true
      · rw [ite_eq_left u, ite_eq_left u]
      · rw [ite_eq_right u, ite_eq_right u]
        by_cases same : ∀ m ∈ rest, m.content = first.content
        · have same' : ∀ m ∈ rest.map (moved to), m.content = (moved to first).content := by
            intro m hm
            rcases List.mem_map.mp hm with ⟨x, hx, rfl⟩
            simpa [moved] using same x hx
          rw [ite_eq_left same', ite_eq_left same]; rfl
        · have same' : ¬∀ m ∈ rest.map (moved to), m.content = (moved to first).content := by
            intro h'
            apply same
            intro x hx
            have := h' (moved to x) (List.mem_map_of_mem hx)
            simpa [moved] using this
          rw [ite_eq_right same', ite_eq_right same]
    | some wanted =>
      dsimp only
      rw [← List.map_cons, List.find?_map]
      have same : ((fun m : Model => m.readable && m.content == wanted) ∘ moved to) =
          fun m => m.readable && m.content == wanted := rfl
      rw [same, hasUnreadable_map (first :: rest) to]
      cases (first :: rest).find? (fun m => m.readable && m.content == wanted) <;> rfl

/-- The recognizer, the detector, and the diarization model of a run that names
the speakers. -/
abbrev Contents := Nat × Nat × Option Nat

structure Journal where
  identity : Option Nat
  records : List Contents

def attempt (identity : Contents → Nat) (journal : Journal) (job : Contents × Nat) : Journal :=
  match journal.identity with
  | none => ⟨some (identity job.1), List.replicate job.2 job.1⟩
  | some made =>
      if made = identity job.1 then ⟨some made, journal.records ++ List.replicate job.2 job.1⟩
      else journal

theorem refused_job_keeps_the_journal {identity : Contents → Nat} {made : Nat}
    {records : List Contents} {job : Contents × Nat} (other : made ≠ identity job.1) :
    attempt identity ⟨some made, records⟩ job = ⟨some made, records⟩ := by
  simp [attempt, other]

theorem a_journal_has_one_choice_of_models {identity : Contents → Nat}
    (apart : ∀ a b, identity a = identity b → a = b) (jobs : List (Contents × Nat)) :
    ∃ made, ∀ record ∈ (jobs.foldl (attempt identity) ⟨none, []⟩).records, record = made := by
  have keep : ∀ (jobs : List (Contents × Nat)) (pair : Contents) (records : List Contents),
      (∀ record ∈ records, record = pair) →
      ∀ record ∈ (jobs.foldl (attempt identity) ⟨some (identity pair), records⟩).records,
        record = pair := by
    intro jobs
    induction jobs with
    | nil => intro pair records h; exact h
    | cons job jobs ih =>
      intro pair records h
      rw [List.foldl_cons]
      by_cases e : identity pair = identity job.1
      · have same := apart _ _ e
        have opened : attempt identity ⟨some (identity pair), records⟩ job =
            ⟨some (identity pair), records ++ List.replicate job.2 job.1⟩ := by
          simp [attempt, e]
        rw [opened]
        refine ih pair _ ?_
        intro record mem
        rcases List.mem_append.mp mem with mem | mem
        · exact h record mem
        · rw [List.eq_of_mem_replicate mem, same]
      · rw [refused_job_keeps_the_journal e]
        exact ih pair records h
  cases jobs with
  | nil => exact ⟨(0, 0, none), by simp⟩
  | cons job jobs =>
    exact ⟨job.1, keep jobs job.1 _ fun _ mem => List.eq_of_mem_replicate mem⟩

end Umayado.ModelSelection
