import Lean

set_option autoImplicit false

/-!
`src/timeline.rs::frames_to_ticks` rounds `frames * denom / (numer * rate)`
to the nearest tick, ties up, then saturates at `i64::MAX`. The half-tick
bound applies before saturation. The intermediate bounds justify using Nat
for Rust's u128 arithmetic. The Rust test checks the same bound on 12 bases.
-/

namespace Umayado.Timeline

/-- The largest value a Rust `u32` holds. -/
def u32Max : Nat := 2 ^ 32 - 1

/-- The largest value a Rust `u64` holds. -/
def u64Max : Nat := 2 ^ 64 - 1

/-- The largest value a Rust `u128` holds. -/
def u128Max : Nat := 2 ^ 128 - 1

/-- The largest value a Rust `i64` holds, which is where the narrowing stops. -/
def i64Max : Nat := 2 ^ 63 - 1

/-- Ticks one frame lasts, the divisor `frames_to_ticks` rounds by: the time
base's numerator over its denominator is seconds a tick, times the sample rate
is ticks a frame. -/
def perFrame (numer rate : Nat) : Nat := numer * rate

/-- The nearest whole tick to `n / p`, a tie rounded up. This is the division
`frames_to_ticks` performs, written once: the Rust line adds `per_frame / 2`
before dividing by `per_frame`. -/
def nearestTick (n p : Nat) : Nat :=
  (n + p / 2) / p

/-- The quotient `frames_to_ticks` computes before it narrows to `i64`. -/
def roundedTicks (frames denom perFrame : Nat) : Nat :=
  nearestTick (frames * denom) perFrame

/-- The tick count `frames_to_ticks` returns: `roundedTicks`, saturating at
`i64::MAX`, which is what `i64::try_from(ticks).unwrap_or(i64::MAX)` does. -/
def framesToTicks (frames numer denom rate : Nat) : Nat :=
  min (roundedTicks frames denom (perFrame numer rate)) i64Max

/-! ## The rounding itself -/

/-- Half a tick is all the conversion may be off by, in both directions, with
no subtraction so no side can wrap below zero. `n` is `frames * denom` and `p`
is `perFrame`. -/
theorem roundedTicks_error (n p : Nat) (hp : 1 ≤ p) :
    2 * (nearestTick n p * p) ≤ 2 * n + p ∧
      2 * n ≤ 2 * (nearestTick n p * p) + p := by
  unfold nearestTick
  have hhalf : 2 * (p / 2) ≤ p := by
    have := Nat.div_mul_le_self p 2
    omega
  have hlo : (n + p / 2) / p * p ≤ n + p / 2 := Nat.div_mul_le_self _ _
  -- The quotient is the one below it plus one at most: adding `p / 2` cannot
  -- carry past the next whole tick twice.
  have hhi : n ≤ (n + p / 2) / p * p + p / 2 := by
    have hlt : n + p / 2 < ((n + p / 2) / p + 1) * p := by
      rw [← Nat.div_lt_iff_lt_mul (show 0 < p by omega)]
      omega
    rw [Nat.succ_mul] at hlt
    -- `p = 2 * (p / 2) + p % 2`, so `p / 2` is within a half tick of `p`.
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

/-- The bound a reader of the Rust test would state it as: the difference
between the rounded and the exact tick count, over `Int` so either sign fits,
doubled, is at most the ticks a frame lasts. This is
`error * 2 <= per_frame` in `a_frame_length_is_rounded_to_the_nearest_tick`,
for every frame count rather than for the ones that test samples. -/
theorem roundedTicks_natAbs_halfTick (n p : Nat) (hp : 1 ≤ p) :
    (((nearestTick n p * p : Nat) : Int) - (n : Int)).natAbs * 2 ≤ p := by
  obtain ⟨hlo, hhi⟩ := roundedTicks_error n p hp
  -- `d` is how far the rounded value sits from the exact one.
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

/-- The bound is tight: an exact half tick rounds up, so no smaller multiple of
a whole tick would do. -/
theorem roundedTicks_error_is_attained :
    ∃ n p, 1 ≤ p ∧ ((((nearestTick n p * p : Nat) : Int) - (n : Int)).natAbs * 2 = p) :=
  ⟨5, 10, by decide, by decide⟩

/-! ## The `u128` arithmetic the Rust code runs

Each Rust input is bounded by its type. The largest intermediate is
`frames * denom + perFrame / 2 < 2 ^ 96 + 2 ^ 63 < 2 ^ 97`, so nothing wraps
and the `Nat` model above is the `u128` value the Rust code computes. -/

/-- A time base's numerator and a sample rate are both nonzero in Rust, so the
ticks a frame lasts never divide by zero. -/
theorem perFrame_pos {numer rate : Nat} (hn : 1 ≤ numer) (hr : 1 ≤ rate) :
    1 ≤ perFrame numer rate :=
  Nat.one_le_iff_ne_zero.mpr (Nat.mul_ne_zero (by omega) (by omega))

/-- `perFrame` is under `2 ^ 64` for any numerator and rate a `u32` holds. -/
theorem perFrame_lt_two_pow_64 {numer rate : Nat} (hn : numer ≤ u32Max)
    (hr : rate ≤ u32Max) : perFrame numer rate < 2 ^ 64 := by
  have h1 : numer < 2 ^ 32 := by
    have : u32Max < 2 ^ 32 := by decide
    omega
  have h2 : rate < 2 ^ 32 := by
    have : u32Max < 2 ^ 32 := by decide
    omega
  have h := Nat.mul_lt_mul'' h1 h2
  rw [← Nat.pow_add] at h
  simpa [perFrame] using h

/-- A `u64` frame count times a `u32` denominator is under `2 ^ 96`. -/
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

/-- `frames * denom + perFrame / 2` fits in a `u128`, for every input a `u64`
frame count, a `u32` numerator, a `u32` denominator and a `u32` rate allow. -/
theorem u128_no_wrap {frames numer denom rate : Nat} (hf : frames ≤ u64Max)
    (hn : numer ≤ u32Max) (hd : denom ≤ u32Max) (hr : rate ≤ u32Max) :
    frames * denom + perFrame numer rate / 2 < 2 ^ 128 := by
  have hprod := frames_denom_lt_two_pow_96 hf hd
  have hframe := perFrame_lt_two_pow_64 hn hr
  have hhalf : perFrame numer rate / 2 < 2 ^ 63 := by
    rw [Nat.div_lt_iff_lt_mul (show 0 < 2 by omega), ← Nat.pow_succ]
    simpa using hframe
  have hsum : frames * denom + perFrame numer rate / 2 < 2 ^ 96 + 2 ^ 63 :=
    Nat.add_lt_add hprod hhalf
  have hcut : (2 : Nat) ^ 96 + 2 ^ 63 < 2 ^ 128 := by decide
  exact Nat.lt_trans hsum hcut

/-- The same sum stated in Rust's terms: it never reaches `u128::MAX`, so the
`u128` the Rust code computes with holds it whole. -/
theorem u128_no_wrap_at_max {frames numer denom rate : Nat} (hf : frames ≤ u64Max)
    (hn : numer ≤ u32Max) (hd : denom ≤ u32Max) (hr : rate ≤ u32Max) :
    frames * denom + perFrame numer rate / 2 ≤ u128Max := by
  have := u128_no_wrap hf hn hd hr
  unfold u128Max
  omega

/-- The quotient is no larger than the sum it divides, so it fits too. -/
theorem roundedTicks_lt_two_pow_128 {frames numer denom rate : Nat}
    (hf : frames ≤ u64Max) (hn : numer ≤ u32Max) (hd : denom ≤ u32Max)
    (hr : rate ≤ u32Max) :
    roundedTicks frames denom (perFrame numer rate) < 2 ^ 128 := by
  have hsum := u128_no_wrap hf hn hd hr
  unfold roundedTicks
  exact Nat.lt_of_le_of_lt (Nat.div_le_self _ _) hsum

/-! ## The narrowing to `i64` -/

/-- The narrowing never returns more than `i64::MAX`. -/
theorem framesToTicks_le_i64Max (frames numer denom rate : Nat) :
    framesToTicks frames numer denom rate ≤ i64Max :=
  Nat.min_le_right _ _

/-- A value that fits in an `i64` comes back unchanged. -/
theorem framesToTicks_eq_roundedTicks {frames numer denom rate : Nat}
    (h : roundedTicks frames denom (perFrame numer rate) ≤ i64Max) :
    framesToTicks frames numer denom rate = roundedTicks frames denom (perFrame numer rate) :=
  Nat.min_eq_left h

/-- A value past the end of the `i64` range comes back as the end of it. -/
theorem framesToTicks_eq_i64Max {frames numer denom rate : Nat}
    (h : i64Max < roundedTicks frames denom (perFrame numer rate)) :
    framesToTicks frames numer denom rate = i64Max :=
  Nat.min_eq_right (Nat.le_of_lt h)

/-- The narrowing never quietly clamps: anything the caller gets that is below
`i64::MAX` is the exact nearest tick. -/
theorem framesToTicks_no_silent_clamp {frames numer denom rate : Nat}
    (h : framesToTicks frames numer denom rate < i64Max) :
    framesToTicks frames numer denom rate = roundedTicks frames denom (perFrame numer rate) := by
  have hle : roundedTicks frames denom (perFrame numer rate) ≤ i64Max := by
    by_cases hfit : roundedTicks frames denom (perFrame numer rate) ≤ i64Max
    · exact hfit
    · rw [framesToTicks_eq_i64Max (by omega)] at h
      omega
  exact framesToTicks_eq_roundedTicks hle

/-- Half a tick of error, stated of what `frames_to_ticks` returns, for every
length whose nearest tick fits in an `i64`. -/
theorem framesToTicks_halfTick {frames numer denom rate : Nat} (hn : 1 ≤ numer)
    (hr : 1 ≤ rate)
    (hfit : roundedTicks frames denom (perFrame numer rate) ≤ i64Max) :
    2 * (framesToTicks frames numer denom rate * perFrame numer rate) ≤
        2 * (frames * denom) + perFrame numer rate ∧
      2 * (frames * denom) ≤
        2 * (framesToTicks frames numer denom rate * perFrame numer rate) +
          perFrame numer rate := by
  rw [framesToTicks_eq_roundedTicks hfit]
  exact roundedTicks_error (frames * denom) (perFrame numer rate)
    (perFrame_pos hn hr)

/-- Saturation is not the bound's loophole: a saturated result means the exact
length is at least `i64::MAX` ticks, so the half-tick guarantee never covered
that length in the first place. -/
theorem framesToTicks_saturates_only_past_i64 {frames numer denom rate : Nat}
    (hn : 1 ≤ numer) (hr : 1 ≤ rate)
    (h : i64Max < roundedTicks frames denom (perFrame numer rate)) :
    i64Max * perFrame numer rate ≤ frames * denom := by
  have hp : 0 < perFrame numer rate := perFrame_pos hn hr
  have hstep : (i64Max + 1) * perFrame numer rate ≤
      frames * denom + perFrame numer rate / 2 := by
    rw [← Nat.le_div_iff_mul_le hp]
    exact Nat.succ_le_of_lt h
  have hhalf : perFrame numer rate / 2 ≤ perFrame numer rate :=
    Nat.div_le_self _ _
  rw [Nat.succ_mul] at hstep
  unfold i64Max at *
  omega

/-- More frames never means fewer ticks, so a caller's clock cannot run
backwards when the narrowing clamps. -/
theorem framesToTicks_mono {frames frames' numer denom rate : Nat}
    (h : frames ≤ frames') :
    framesToTicks frames numer denom rate ≤ framesToTicks frames' numer denom rate := by
  have hticks : roundedTicks frames denom (perFrame numer rate) ≤
      roundedTicks frames' denom (perFrame numer rate) := by
    unfold roundedTicks
    exact Nat.div_le_div_right
      (Nat.add_le_add_right (Nat.mul_le_mul_right denom h) _)
  exact Nat.le_min.mpr
    ⟨Nat.le_trans (Nat.min_le_left _ _) hticks, Nat.min_le_right _ _⟩

/-- A time base of one tick a frame makes a frame exactly one tick, which is
`frames_in_a_sample_time_base_are_ticks` in `src/timeline.rs`. -/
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
  unfold framesToTicks roundedTicks nearestTick perFrame
  rw [Nat.one_mul, hdiv]
  exact Nat.min_eq_left hf

/-- The two values `a_media_foundation_gap_is_measured_in_hundred_nanoseconds`
asserts in Rust, reproduced by the model: 441 frames of 44.1 kHz in a 10 MHz
base is 100 000 ticks, and one frame is 227. -/
theorem framesToTicks_media_foundation :
    framesToTicks 441 1 10_000_000 44_100 = 100_000 ∧
      framesToTicks 1 1 10_000_000 44_100 = 227 := by
  decide

run_cmd do
  for theoremName in [``roundedTicks_natAbs_halfTick, ``u128_no_wrap,
      ``framesToTicks_halfTick, ``framesToTicks_saturates_only_past_i64,
      ``framesToTicks_mono, ``framesToTicks_media_foundation] do
    for ax in ← Lean.collectAxioms theoremName do
      unless [``propext, ``Classical.choice, ``Quot.sound].contains ax do
        throwError "Unexpected axiom {ax} in {theoremName}"

end Umayado.Timeline
