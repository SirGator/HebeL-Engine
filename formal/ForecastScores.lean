import Std

/-! Exact-rational specification of the terminal direction frequencies in
`Forecast::from_paths` and the unscaled multiclass Brier score in `Scores::record`. -/
namespace Hebel.ForecastScores

inductive Direction where
  | down | flat | up
  deriving DecidableEq

structure Triple (α : Type) where
  down : α
  flat : α
  up : α
  deriving DecidableEq

def counts : List Direction → Triple Nat
  | [] => ⟨0, 0, 0⟩
  | x :: xs =>
    let c := counts xs
    match x with
    | .down => {c with down := c.down + 1}
    | .flat => {c with flat := c.flat + 1}
    | .up   => {c with up := c.up + 1}

theorem count_partition (xs : List Direction) :
    (counts xs).down + (counts xs).flat + (counts xs).up = xs.length := by
  induction xs with
  | nil => rfl
  | cons x xs ih => cases x <;> simp only [counts, List.length_cons] <;> omega

def frequencies (xs : List Direction) : Triple Rat :=
  let c := counts xs
  ⟨(c.down : Rat) / xs.length, (c.flat : Rat) / xs.length, (c.up : Rat) / xs.length⟩

theorem mass_one (xs : List Direction) (h : xs ≠ []) :
    (frequencies xs).down + (frequencies xs).flat + (frequencies xs).up = 1 := by
  have hn : (xs.length : Rat) ≠ 0 := by
    simpa using h
  have hsum := congrArg (fun n : Nat => (n : Rat)) (count_partition xs)
  simp only [Rat.natCast_add] at hsum
  simp only [frequencies, Rat.div_def]
  rw [← Rat.add_mul, ← Rat.add_mul, hsum, Rat.mul_inv_cancel _ hn]

theorem frequencies_nonneg (xs : List Direction) (h : xs ≠ []) :
    0 ≤ (frequencies xs).down ∧ 0 ≤ (frequencies xs).flat ∧ 0 ≤ (frequencies xs).up := by
  have hn := Rat.inv_pos.mpr (Rat.natCast_pos.mpr (List.length_pos_iff.mpr h))
  have ratio (k : Nat) : 0 ≤ (k : Rat) / xs.length :=
    Rat.mul_nonneg Rat.natCast_nonneg (Rat.le_of_lt hn)
  exact ⟨ratio _, ratio _, ratio _⟩

def oneHot : Direction → Triple Rat
  | .down => ⟨1, 0, 0⟩
  | .flat => ⟨0, 1, 0⟩
  | .up   => ⟨0, 0, 1⟩

def squaredDistance (a b : Triple Rat) : Rat :=
  (a.down - b.down)^2 + (a.flat - b.flat)^2 + (a.up - b.up)^2

def brier (q : Triple Rat) (observed : Direction) : Rat :=
  squaredDistance q (oneHot observed)

def expectedBrier (p q : Triple Rat) : Rat :=
  p.down * brier q .down + p.flat * brier q .flat + p.up * brier q .up

/-- Reporting q instead of the true distribution p costs exactly this squared distance. -/
theorem brier_regret (p q : Triple Rat) (h : p.down + p.flat + p.up = 1) :
    expectedBrier p q - expectedBrier p p = squaredDistance q p := by
  have hp : p.up = 1 - p.down - p.flat := by grind
  simp only [expectedBrier, brier, oneHot, squaredDistance, hp]
  grind

theorem brier_strictly_proper (p q : Triple Rat) (h : p.down + p.flat + p.up = 1)
    (different : q ≠ p) : expectedBrier p p < expectedBrier p q := by
  have regret := brier_regret p q h
  have square (a b : Rat) : 0 ≤ (a-b)^2 := Lean.Grind.OrderedRing.sq_nonneg
  have zero (a b : Rat) (hz : (a-b)^2 = 0) : a = b := by
    have hh : (a-b) * (a-b) = 0 := by grind
    have := Rat.mul_eq_zero.mp hh
    grind
  have sd := square q.down p.down
  have sf := square q.flat p.flat
  have su := square q.up p.up
  simp only [squaredDistance] at regret
  apply Classical.byContradiction
  intro fail
  apply different
  have hd := zero q.down p.down (by grind)
  have hf := zero q.flat p.flat (by grind)
  have hu := zero q.up p.up (by grind)
  cases q; cases p; simp_all

end Hebel.ForecastScores
