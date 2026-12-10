import Std

/-! Exact expected shortfall of equally weighted empirical losses, sorted largest first.
Loss magnitudes are rational and repeated values are distinct observations. -/
namespace Hebel.TailRisk

/-- Zero-based position of the fractional atom (or next atom at an exact multiple). -/
def cutoff (xs : List Rat) (h : 0 < xs.length) : Rat :=
  xs[xs.length / 100]'(by omega)

/-- In units of one hundredth of a sample, the upper 1% contains n units:
100 units per full observation and n % 100 units of the next. -/
def cvar99 (xs : List Rat) (h : 0 < xs.length) : Rat :=
  (100 * (xs.take (xs.length / 100)).sum + (xs.length % 100 : Nat) * cutoff xs h) / xs.length

def excess (xs : List Rat) (t : Rat) : Rat := (xs.map (fun x => max (x - t) 0)).sum

def objective (xs : List Rat) (t : Rat) : Rat := t + 100 * excess xs t / xs.length

private theorem excess_append (a b : List Rat) (t : Rat) :
    excess (a ++ b) t = excess a t + excess b t := by simp [excess, List.sum_append]

private theorem excess_nonneg (xs : List Rat) (t : Rat) : 0 ≤ excess xs t := by
  induction xs with
  | nil => exact Rat.le_refl
  | cons x xs ih =>
    change 0 ≤ max (x - t) 0 + excess xs t
    grind

private theorem excess_zero {xs : List Rat} (t : Rat) (below : ∀ x ∈ xs, x ≤ t) :
    excess xs t = 0 := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    have := below x (by simp)
    have rest := ih (fun y hy => below y (by simp [hy]))
    change max (x - t) 0 + excess xs t = 0
    grind

/-- In the two partitions returned by partial selection, only the upper partition
contributes excess. Either partition can contain ties in any order. -/
theorem partition_excess (above below : List Rat) (t : Rat)
    (ha : ∀ x ∈ above, t ≤ x) (hb : ∀ x ∈ below, x ≤ t) :
    excess (above ++ t :: below) t = (above.map (fun x => x - t)).sum := by
  have suffix : ∀ x ∈ t :: below, x ≤ t := by
    intro x hx
    rcases List.mem_cons.mp hx with rfl | hx
    · exact Rat.le_refl
    · exact hb _ hx
  rw [excess_append, excess_zero t suffix, Rat.add_zero]
  unfold excess
  exact congrArg List.sum (List.map_congr_left (by
    intro x hx
    have := ha x hx
    grind))

private theorem excess_linear (xs : List Rat) (t : Rat) :
    xs.sum - (xs.length : Rat) * t ≤ excess xs t ∧
    ((∀ x ∈ xs, t ≤ x) → xs.sum - (xs.length : Rat) * t = excess xs t) := by
  induction xs with
  | nil => simp [excess]; grind
  | cons x xs ih =>
    obtain ⟨le, eq⟩ := ih
    simp only [List.sum_cons, List.length_cons, Rat.natCast_add, Rat.natCast_ofNat]
    change _ ≤ max (x - t) 0 + excess xs t ∧ (_ → _ = max (x - t) 0 + excess xs t)
    constructor
    · grind
    · intro hall
      have := hall x (by simp)
      have := eq (fun y hy => hall y (by simp [hy]))
      grind

private theorem size_split (n : Nat) :
    (n : Rat) = 100 * ((n / 100 : Nat) : Rat) + ((n % 100 : Nat) : Rat) := by
  have h : n = 100 * (n / 100) + n % 100 := by omega
  simpa [Rat.natCast_add, Rat.natCast_mul] using congrArg (fun m : Nat => (m : Rat)) h

private theorem objective_mul_length {xs : List Rat} (h : 0 < xs.length) (t : Rat) :
    objective xs t * xs.length = t * xs.length + 100 * excess xs t := by
  have hn : (xs.length : Rat) ≠ 0 := Rat.ne_of_gt (Rat.natCast_pos.mpr h)
  unfold objective
  rw [Rat.add_mul, Rat.div_mul_cancel hn]

private theorem cvar_mul_length {xs : List Rat} (h : 0 < xs.length) :
    cvar99 xs h * xs.length =
      100 * (xs.take (xs.length / 100)).sum + (xs.length % 100 : Nat) * cutoff xs h := by
  exact Rat.div_mul_cancel (Rat.ne_of_gt (Rat.natCast_pos.mpr h))

/-- The weighted tail formula is bounded by the expected excess objective at every
threshold. This part needs no ordering assumption. -/
theorem cvar99_le_objective (xs : List Rat) (h : 0 < xs.length) (t : Rat) :
    cvar99 xs h ≤ objective xs t := by
  let k := xs.length / 100
  let a := xs.take k
  let v := cutoff xs h
  let b := xs.drop (k + 1)
  have hk : k < xs.length := by dsimp [k]; omega
  have ha : a.length = k := List.length_take_of_le (by omega)
  have split : xs = a ++ v :: b := by
    change xs = xs.take k ++ xs[k] :: xs.drop (k + 1)
    rw [← List.drop_eq_getElem_cons hk, List.take_append_drop]
  have parts : excess xs t = excess a t + (max (v - t) 0 + excess b t) := by
    calc excess xs t = excess (a ++ v :: b) t := congrArg (fun l => excess l t) split
         _ = _ := excess_append ..
  have lower := (excess_linear a t).1
  rw [ha] at lower
  have nonneg := excess_nonneg b t
  let r : Rat := (xs.length % 100 : Nat)
  have hr : r ≤ 100 := Rat.natCast_le_natCast.mpr (show xs.length % 100 ≤ 100 by omega)
  have hr₀ : 0 ≤ r := Rat.natCast_nonneg
  have weighted : r * (v - t) ≤ 100 * max (v - t) 0 := by
    by_cases hv : 0 ≤ v - t
    · have := Rat.mul_le_mul_of_nonneg_right hr hv
      grind
    · have := Rat.mul_le_mul_of_nonneg_left (a := v-t) (b := 0) (by grind) hr₀
      grind
  have size := size_split xs.length
  change (xs.length : Rat) = 100 * (k : Rat) + r at size
  have eq1 := cvar_mul_length h
  change cvar99 xs h * xs.length = 100 * a.sum + r * v at eq1
  have eq2 := objective_mul_length h t
  have positive := Rat.natCast_pos.mpr h
  apply Classical.byContradiction
  intro failed
  have := Rat.mul_lt_mul_of_pos_right (Rat.not_le.mp failed) positive
  have term := congrArg (fun m => t * m) size
  rw [term, parts] at eq2
  grind only

/-- Partial selection suffices: after the leading n/100 losses all excesses at the cutoff vanish. -/
theorem excess_at_cutoff (xs : List Rat) (h : 0 < xs.length)
    (sorted : xs.Pairwise (· ≥ ·)) :
    excess xs (cutoff xs h) = (xs.take (xs.length / 100)).sum - ((xs.length / 100 : Nat) : Rat) * cutoff xs h := by
  let k := xs.length / 100
  let a := xs.take k
  let v := cutoff xs h
  have hk : k < xs.length := by dsimp [k]; omega
  have upper : ∀ x ∈ a, v ≤ x := by
    intro x hx
    obtain ⟨i, hi, rfl⟩ := List.mem_take_iff_getElem.mp hx
    exact sorted.rel_getElem_of_lt (by omega) hk (by omega)
  have lower : ∀ x ∈ xs.drop k, x ≤ v := by
    intro x hx
    obtain ⟨i, hi, rfl⟩ := List.mem_drop_iff_getElem.mp hx
    cases i with
    | zero => simp [v, cutoff, k]
    | succ i => exact sorted.rel_getElem_of_lt hk (by omega) (by omega)
  have parts : excess xs v = excess a v + excess (xs.drop k) v := by
    calc excess xs v = excess (a ++ xs.drop k) v := by rw [List.take_append_drop]
         _ = _ := excess_append ..
  rw [excess_zero v lower] at parts
  have total := (excess_linear a v).2 upper
  have len : a.length = k := List.length_take_of_le (by omega)
  rw [len] at total
  change excess xs v = a.sum - (k : Rat) * v
  grind only

/-- At the order statistic the objective attains its minimum, including ties. -/
theorem cvar99_eq_objective_cutoff (xs : List Rat) (h : 0 < xs.length)
    (sorted : xs.Pairwise (· ≥ ·)) : cvar99 xs h = objective xs (cutoff xs h) := by
  let k := xs.length / 100
  let a := xs.take k
  let v := cutoff xs h
  have total := excess_at_cutoff xs h sorted
  change excess xs v = a.sum - (k : Rat) * v at total
  have size := size_split xs.length
  have eq1 := cvar_mul_length h
  have eq2 := objective_mul_length h v
  change cvar99 xs h * xs.length = 100 * a.sum + (xs.length % 100 : Nat) * v at eq1
  change (xs.length : Rat) = 100 * (k : Rat) + (xs.length % 100 : Nat) at size
  change cvar99 xs h = objective xs v
  have hn : (xs.length : Rat) ≠ 0 := Rat.ne_of_gt (Rat.natCast_pos.mpr h)
  have term := congrArg (fun m => v * m) size
  rw [term, total] at eq2
  have product_eq : cvar99 xs h * xs.length = objective xs v * xs.length := by grind only
  simpa only [Rat.mul_div_cancel hn] using congrArg (fun z : Rat => z / (xs.length : Rat)) product_eq

/-- Expected shortfall lies between the cutoff loss and the worst observation. -/
theorem cvar99_bounds (xs : List Rat) (h : 0 < xs.length) (sorted : xs.Pairwise (· ≥ ·)) :
    cutoff xs h ≤ cvar99 xs h ∧ cvar99 xs h ≤ xs[0] := by
  constructor
  · rw [cvar99_eq_objective_cutoff xs h sorted]
    have hn := Rat.natCast_pos.mpr h
    have nonneg := excess_nonneg xs (cutoff xs h)
    have hmul := Rat.mul_nonneg (a := 100) (by decide) nonneg
    have hinv := Rat.le_of_lt (Rat.inv_pos.mpr hn)
    have := Rat.mul_nonneg hmul hinv
    unfold objective
    rw [Rat.div_def]
    grind only
  · have below : ∀ x ∈ xs, x ≤ xs[0] := by
      intro x hx
      obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hx
      cases i with
      | zero => exact Rat.le_refl
      | succ _ => exact sorted.rel_getElem_of_lt h hi (by omega)
    have := cvar99_le_objective xs h xs[0]
    simpa [objective, excess_zero _ below, Rat.div_def, Rat.add_zero] using this

/-- At most one observation fills the tail when the sample size is at most 100. -/
theorem cvar99_small_sample (xs : List Rat) (h : 0 < xs.length) (small : xs.length ≤ 100) :
    cvar99 xs h = xs[0] := by
  have hn := Rat.ne_of_gt (Rat.natCast_pos.mpr h)
  have weighted := cvar_mul_length h
  by_cases lt : xs.length < 100
  · have hk : xs.length / 100 = 0 := by omega
    have hr : xs.length % 100 = xs.length := by omega
    simp [cutoff, hk, hr] at weighted
    have eq : cvar99 xs h * xs.length = xs[0] * xs.length := by grind only
    simpa only [Rat.mul_div_cancel hn] using congrArg (fun z : Rat => z / (xs.length : Rat)) eq
  · have hk : xs.length / 100 = 1 := by omega
    have hr : xs.length % 100 = 0 := by omega
    have len : (xs.length : Rat) = 100 := Rat.natCast_inj.mpr (show xs.length = 100 by omega)
    have first : (xs.take 1).sum = xs[0] := by cases xs <;> simp_all [Rat.add_zero]
    rw [hk, hr, first] at weighted
    have eq : cvar99 xs h * xs.length = xs[0] * xs.length := by grind only
    simpa only [Rat.mul_div_cancel hn] using congrArg (fun z : Rat => z / (xs.length : Rat)) eq

end Hebel.TailRisk
