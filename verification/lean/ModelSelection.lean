/-! The choice of one model in `src/models.rs`, for a folder of any size, and
the journal any number of jobs share.

`closest` is `best_fit` with the filter after it, `oneContent` is `one_content`,
and `choose` is `Catalog::pin` with every file already hashed. -/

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
  | other
  deriving DecidableEq, Repr

/-- A listed file. `short` holds the ID without some of its parts, and `content`
stands for the SHA-256. -/
structure Model where
  id : Nat
  short : List Nat
  task : Task
  content : Nat
  path : Nat
  deriving DecidableEq, Repr

structure Selector where
  name : Nat
  content : Option Nat
  deriving DecidableEq, Repr

def Model.fit (m : Model) (name : Nat) : Fit :=
  if m.id = name then .whole else if name ∈ m.short then .short else .no

inductive Refusal where
  | unknown
  | wrongTask
  | ambiguous
  | otherContent
  deriving DecidableEq, Repr

def named (models : List Model) (name : Nat) (task : Task) (fit : Fit) : List Model :=
  models.filter fun m => decide (m.fit name = fit ∧ m.task = task)

def closest (models : List Model) (name : Nat) (task : Task) : List Model :=
  if named models name task .whole = [] then named models name task .short
  else named models name task .whole

def oneContent (wanted : Option Nat) (first : Model) (rest : List Model) :
    Except Refusal Model :=
  match wanted with
  | some wanted =>
      match (first :: rest).find? (fun m => m.content == wanted) with
      | some m => .ok m
      | none => .error .otherContent
  | none =>
      if ∀ m ∈ rest, m.content = first.content then .ok first else .error .ambiguous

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

/-- A choice is one of the closest models, made by `oneContent`. -/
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
    split at h
    · cases h; simp
    · cases h
  | some wanted =>
    dsimp only at h
    cases found : (first :: rest).find? (fun m => m.content == wanted) with
    | none => rw [found] at h; cases h
    | some x => rw [found] at h; cases h; exact List.mem_of_find?_eq_some found

theorem chosen_mem {models : List Model} {selector : Selector} {task : Task} {m : Model}
    (h : choose models selector task = .ok m) : m ∈ closest models selector.name task := by
  obtain ⟨first, rest, found, one⟩ := choose_ok h
  rw [found]
  exact oneContent_mem one

/-- A chosen model is in the folder, does the task and has the name. -/
theorem chosen_fits {models : List Model} {selector : Selector} {task : Task} {m : Model}
    (h : choose models selector task = .ok m) :
    m ∈ models ∧ m.task = task ∧ m.fit selector.name ≠ .no :=
  mem_closest (chosen_mem h)

/-- A selector with a hash never gives another content. -/
theorem chosen_has_wanted_content {models : List Model} {name wanted : Nat} {task : Task}
    {m : Model} (h : choose models ⟨name, some wanted⟩ task = .ok m) : m.content = wanted := by
  obtain ⟨first, rest, _, one⟩ := choose_ok h
  unfold oneContent at one
  dsimp only at one
  cases found : (first :: rest).find? (fun m => m.content == wanted) with
  | none => rw [found] at one; cases one
  | some x =>
    rw [found] at one
    cases one
    simpa using List.find?_some found

/-- Without a hash, every model the name leads to has the chosen content. -/
theorem chosen_is_the_only_content {models : List Model} {name : Nat} {task : Task} {m : Model}
    (h : choose models ⟨name, none⟩ task = .ok m) :
    ∀ other ∈ closest models name task, other.content = m.content := by
  obtain ⟨first, rest, found, one⟩ := choose_ok h
  unfold oneContent at one
  dsimp only at one found
  split at one
  next same =>
    cases one
    intro other mem
    rw [found] at mem
    rcases List.mem_cons.mp mem with rfl | mem
    · rfl
    · exact same other mem
  · cases one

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

/-- The content chosen without a hash depends on which files the folder holds and
not on the order they are read in. -/
theorem order_does_not_matter {models others : List Model} {name : Nat} {task : Task}
    {m n : Model} (same : ∀ x, x ∈ models ↔ x ∈ others)
    (hm : choose models ⟨name, none⟩ task = .ok m)
    (hn : choose others ⟨name, none⟩ task = .ok n) : m.content = n.content :=
  (chosen_is_the_only_content hm n
    ((mem_closest_congr same name task n).mpr (chosen_mem hn))).symm

/-- A listed ID gives its model's content, even when the ID is also short for
another model, unless a file of other content has the same ID and task. -/
theorem listed_id_is_choosable {models : List Model} {m : Model} (mem : m ∈ models)
    (alone : ∀ x ∈ models, x.id = m.id → x.task = m.task → x.content = m.content) :
    ∃ chosen, choose models ⟨m.id, none⟩ m.task = .ok chosen ∧ chosen.content = m.content := by
  have whole : ∀ x ∈ named models m.id m.task .whole, x.content = m.content := by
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
    have same : ∀ x ∈ rest, x.content = first.content := fun x h => by
      rw [whole x (by simp [h]), whole first (by simp)]
    exact ⟨first, ite_eq_left same, whole first (by simp)⟩

def moved (to : Model → Nat) (m : Model) : Model := { m with path := to m }

/-- Moving or renaming files changes neither a refusal nor the chosen content. -/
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
    cases selector.content with
    | none =>
      dsimp only
      by_cases same : ∀ m ∈ rest, m.content = first.content
      · rw [ite_eq_left same, ite_eq_left (by simpa [moved] using same)]; rfl
      · rw [ite_eq_right same, ite_eq_right (by simpa [moved] using same)]
    | some wanted =>
      dsimp only
      rw [← List.map_cons, List.find?_map]
      have same : ((fun m : Model => m.content == wanted) ∘ moved to) =
          fun m => m.content == wanted := rfl
      rw [same]
      cases (first :: rest).find? (fun m => m.content == wanted) <;> rfl

/-- The contents a job hashed, recognizer then detector. -/
abbrev Contents := Nat × Nat

structure Journal where
  identity : Option Nat
  records : List Contents

/-- One job: it starts a journal, adds `count` records to one with its identity,
or is refused and leaves the journal as it is. -/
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

/-- After any jobs with any models, one pair of models made every record, as long
as the identity tells contents apart, which SHA-256 is assumed to do. -/
theorem a_journal_has_one_pair_of_models {identity : Contents → Nat}
    (apart : ∀ a b, identity a = identity b → a = b) (jobs : List (Contents × Nat)) :
    ∃ pair, ∀ record ∈ (jobs.foldl (attempt identity) ⟨none, []⟩).records, record = pair := by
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
  | nil => exact ⟨(0, 0), by simp⟩
  | cons job jobs =>
    exact ⟨job.1, keep jobs job.1 _ fun _ mem => List.eq_of_mem_replicate mem⟩

end Umayado.ModelSelection
