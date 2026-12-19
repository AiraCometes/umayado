import Lean

set_option autoImplicit false

/-!
`src/timeline.rs::frames_to_ticks` rounds `frames * denom / (numer * rate)`
to the nearest tick, ties up, then saturates at `i64::MAX`. The half-tick
bound applies before saturation. The intermediate bounds justify using Nat
for Rust's u128 arithmetic. The Rust test checks the same bound on 12 bases.
-/

namespace Umayado.Timeline

def u32Max : Nat := 2 ^ 32 - 1

def u64Max : Nat := 2 ^ 64 - 1

def u128Max : Nat := 2 ^ 128 - 1

def i64Max : Nat := 2 ^ 63 - 1

def divisor (numer rate : Nat) : Nat := numer * rate

def nearestTick (n p : Nat) : Nat :=
  (n + p / 2) / p

def roundedTicks (frames denom divisor : Nat) : Nat :=
  nearestTick (frames * denom) divisor

def framesToTicks (frames numer denom rate : Nat) : Nat :=
  min (roundedTicks frames denom (divisor numer rate)) i64Max

theorem roundedTicks_error (n p : Nat) (hp : 1 ≤ p) :
    2 * (nearestTick n p * p) ≤ 2 * n + p ∧
      2 * n ≤ 2 * (nearestTick n p * p) + p := by
  unfold nearestTick
  have hhalf : 2 * (p / 2) ≤ p := by
    have := Nat.div_mul_le_self p 2
    omega
  have hlo : (n + p / 2) / p * p ≤ n + p / 2 := Nat.div_mul_le_self _ _
  have hhi : n ≤ (n + p / 2) / p * p + p / 2 := by
    have hlt : n + p / 2 < ((n + p / 2) / p + 1) * p := by
      rw [← Nat.div_lt_iff_lt_mul (show 0 < p by omega)]
      omega
    rw [Nat.succ_mul] at hlt
    have hsplit : p = 2 * (p / 2) + p % 2 := by
      have := Nat.div_add_mod p 2
      omega
    have hmod : p % 2 ≤ 1 := by
      have := Nat.mod_lt p (show 0 < 2 by omega)
      omega
    omega
  constructor
  · have := Nat.mul_le_mul_left 2 hlo
    rw [Nat.mul_add] at this
    omega
  · have := Nat.mul_le_mul_left 2 hhi
    rw [Nat.mul_add] at this
    omega

theorem roundedTicks_natAbs_halfTick (n p : Nat) (hp : 1 ≤ p) :
    (((nearestTick n p * p : Nat) : Int) - (n : Int)).natAbs * 2 ≤ p := by
  obtain ⟨hlo, hhi⟩ := roundedTicks_error n p hp
  generalize hd : (((nearestTick n p * p : Nat) : Int) - (n : Int)) = d
  have hd1 : -(p : Int) ≤ d * 2 := by
    rw [← hd]
    omega
  have hd2 : d * 2 ≤ (p : Int) := by
    rw [← hd]
    omega
  have hb : (d * 2).natAbs ≤ p := by
    rcases Int.natAbs_eq (d * 2) with h | h
    · rw [h] at hd2
      exact Int.ofNat_le.mp hd2
    · rw [h] at hd1
      have : (((d * 2).natAbs : Nat) : Int) ≤ (p : Int) := by omega
      exact Int.ofNat_le.mp this
  have hmul : (d * 2).natAbs = d.natAbs * 2 := by
    rw [Int.natAbs_mul]
    rfl
  rw [hmul] at hb
  exact hb

theorem roundedTicks_error_is_attained :
    ∃ n p, 1 ≤ p ∧ ((((nearestTick n p * p : Nat) : Int) - (n : Int)).natAbs * 2 = p) :=
  ⟨5, 10, by decide, by decide⟩

theorem divisor_pos {numer rate : Nat} (hn : 1 ≤ numer) (hr : 1 ≤ rate) :
    1 ≤ divisor numer rate :=
  Nat.one_le_iff_ne_zero.mpr (Nat.mul_ne_zero (by omega) (by omega))

theorem divisor_lt_two_pow_64 {numer rate : Nat} (hn : numer ≤ u32Max)
    (hr : rate ≤ u32Max) : divisor numer rate < 2 ^ 64 := by
  have h1 : numer < 2 ^ 32 := by
    have : u32Max < 2 ^ 32 := by decide
    omega
  have h2 : rate < 2 ^ 32 := by
    have : u32Max < 2 ^ 32 := by decide
    omega
  have h := Nat.mul_lt_mul'' h1 h2
  rw [← Nat.pow_add] at h
  simpa [divisor] using h

theorem frames_denom_lt_two_pow_96 {frames denom : Nat} (hf : frames ≤ u64Max)
    (hd : denom ≤ u32Max) : frames * denom < 2 ^ 96 := by
  have h1 : frames < 2 ^ 64 := by
    have : u64Max < 2 ^ 64 := by decide
    omega
  have h2 : denom < 2 ^ 32 := by
    have : u32Max < 2 ^ 32 := by decide
    omega
  have h := Nat.mul_lt_mul'' h1 h2
  rw [← Nat.pow_add] at h
  simpa using h

theorem u128_no_wrap {frames numer denom rate : Nat} (hf : frames ≤ u64Max)
    (hn : numer ≤ u32Max) (hd : denom ≤ u32Max) (hr : rate ≤ u32Max) :
    frames * denom + divisor numer rate / 2 < 2 ^ 128 := by
  have hprod := frames_denom_lt_two_pow_96 hf hd
  have hdivisor := divisor_lt_two_pow_64 hn hr
  have hhalf : divisor numer rate / 2 < 2 ^ 63 := by
    rw [Nat.div_lt_iff_lt_mul (show 0 < 2 by omega), ← Nat.pow_succ]
    simpa using hdivisor
  have hsum : frames * denom + divisor numer rate / 2 < 2 ^ 96 + 2 ^ 63 :=
    Nat.add_lt_add hprod hhalf
  have hcut : (2 : Nat) ^ 96 + 2 ^ 63 < 2 ^ 128 := by decide
  exact Nat.lt_trans hsum hcut

theorem u128_no_wrap_at_max {frames numer denom rate : Nat} (hf : frames ≤ u64Max)
    (hn : numer ≤ u32Max) (hd : denom ≤ u32Max) (hr : rate ≤ u32Max) :
    frames * denom + divisor numer rate / 2 ≤ u128Max := by
  have := u128_no_wrap hf hn hd hr
  unfold u128Max
  omega

theorem roundedTicks_lt_two_pow_128 {frames numer denom rate : Nat}
    (hf : frames ≤ u64Max) (hn : numer ≤ u32Max) (hd : denom ≤ u32Max)
    (hr : rate ≤ u32Max) :
    roundedTicks frames denom (divisor numer rate) < 2 ^ 128 := by
  have hsum := u128_no_wrap hf hn hd hr
  unfold roundedTicks
  exact Nat.lt_of_le_of_lt (Nat.div_le_self _ _) hsum

theorem framesToTicks_le_i64Max (frames numer denom rate : Nat) :
    framesToTicks frames numer denom rate ≤ i64Max :=
  Nat.min_le_right _ _

theorem framesToTicks_eq_roundedTicks {frames numer denom rate : Nat}
    (h : roundedTicks frames denom (divisor numer rate) ≤ i64Max) :
    framesToTicks frames numer denom rate = roundedTicks frames denom (divisor numer rate) :=
  Nat.min_eq_left h

theorem framesToTicks_eq_i64Max {frames numer denom rate : Nat}
    (h : i64Max < roundedTicks frames denom (divisor numer rate)) :
    framesToTicks frames numer denom rate = i64Max :=
  Nat.min_eq_right (Nat.le_of_lt h)

theorem framesToTicks_no_silent_clamp {frames numer denom rate : Nat}
    (h : framesToTicks frames numer denom rate < i64Max) :
    framesToTicks frames numer denom rate = roundedTicks frames denom (divisor numer rate) := by
  have hle : roundedTicks frames denom (divisor numer rate) ≤ i64Max := by
    by_cases hfit : roundedTicks frames denom (divisor numer rate) ≤ i64Max
    · exact hfit
    · rw [framesToTicks_eq_i64Max (by omega)] at h
      omega
  exact framesToTicks_eq_roundedTicks hle

theorem framesToTicks_halfTick {frames numer denom rate : Nat} (hn : 1 ≤ numer)
    (hr : 1 ≤ rate)
    (hfit : roundedTicks frames denom (divisor numer rate) ≤ i64Max) :
    2 * (framesToTicks frames numer denom rate * divisor numer rate) ≤
        2 * (frames * denom) + divisor numer rate ∧
      2 * (frames * denom) ≤
        2 * (framesToTicks frames numer denom rate * divisor numer rate) +
          divisor numer rate := by
  rw [framesToTicks_eq_roundedTicks hfit]
  exact roundedTicks_error (frames * denom) (divisor numer rate)
    (divisor_pos hn hr)

theorem framesToTicks_saturates_only_past_i64 {frames numer denom rate : Nat}
    (hn : 1 ≤ numer) (hr : 1 ≤ rate)
    (h : i64Max < roundedTicks frames denom (divisor numer rate)) :
    i64Max * divisor numer rate ≤ frames * denom := by
  have hp : 0 < divisor numer rate := divisor_pos hn hr
  have hstep : (i64Max + 1) * divisor numer rate ≤
      frames * denom + divisor numer rate / 2 := by
    rw [← Nat.le_div_iff_mul_le hp]
    exact Nat.succ_le_of_lt h
  have hhalf : divisor numer rate / 2 ≤ divisor numer rate :=
    Nat.div_le_self _ _
  rw [Nat.succ_mul] at hstep
  unfold i64Max at *
  omega

theorem framesToTicks_mono {frames frames' numer denom rate : Nat}
    (h : frames ≤ frames') :
    framesToTicks frames numer denom rate ≤ framesToTicks frames' numer denom rate := by
  have hticks : roundedTicks frames denom (divisor numer rate) ≤
      roundedTicks frames' denom (divisor numer rate) := by
    unfold roundedTicks
    exact Nat.div_le_div_right
      (Nat.add_le_add_right (Nat.mul_le_mul_right denom h) _)
  exact Nat.le_min.mpr
    ⟨Nat.le_trans (Nat.min_le_left _ _) hticks, Nat.min_le_right _ _⟩

theorem framesToTicks_sample_base {frames rate : Nat} (hr : 1 ≤ rate)
    (hf : frames ≤ i64Max) : framesToTicks frames 1 rate rate = frames := by
  have hsplit : rate = 2 * (rate / 2) + rate % 2 := by
    have := Nat.div_add_mod rate 2
    omega
  have hmod : rate % 2 ≤ 1 := by
    have := Nat.mod_lt rate (show 0 < 2 by omega)
    omega
  have hdiv : (frames * rate + rate / 2) / rate = frames := by
    refine Nat.div_eq_of_lt_le (Nat.le_add_right _ _) ?_
    rw [Nat.succ_mul]
    omega
  unfold framesToTicks roundedTicks nearestTick divisor
  rw [Nat.one_mul, hdiv]
  exact Nat.min_eq_left hf

/-- The two values `a_media_foundation_gap_is_measured_in_hundred_nanoseconds`
asserts in Rust, reproduced by the model: 441 frames of 44.1 kHz in a 10 MHz
base is 100 000 ticks, and one frame is 227. -/
theorem framesToTicks_media_foundation :
    framesToTicks 441 1 10_000_000 44_100 = 100_000 ∧
      framesToTicks 1 1 10_000_000 44_100 = 227 := by
  decide

end Umayado.Timeline

/- Audit every constant defined in this module, not only a named subset:
`Lean.collectAxioms` walks each constant's transitive proof dependencies, and
anything outside the three standard axioms is rejected. Keep this command last
so every declaration above it is in scope. -/
run_cmd do
  let env ← Lean.getEnv
  let allowed : List Lean.Name := [``propext, ``Classical.choice, ``Quot.sound]
  let mut current : Array Lean.Name := #[]
  for (name, _) in env.constants.toList do
    if (env.getModuleIdxFor? name).isNone then
      current := current.push name
  let mut axioms : Lean.NameSet := {}
  for name in current do
    for ax in ← Lean.collectAxioms name do
      axioms := axioms.insert ax
  let bad := axioms.toList.filter (fun ax => !allowed.contains ax)
  unless bad.isEmpty do
    throwError "Unexpected axioms {bad} in constants defined in this module"
  Lean.logInfo m!"audited {current.size} module constants, axioms: {axioms.toList}"
