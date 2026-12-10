import Std

/-! Finite rank budget for the growth bound in `src/decision.rs`.
The rank calculation describes the Monte Carlo order statistic. Statistical
validity of the underlying block bootstrap requires additional assumptions. -/
namespace Hebel.Bootstrap

/-- 511 draws plus one reference rank, or 1023 draws for a tighter budget. -/
def ranks (numerator denominator : Nat) : Nat :=
  if denominator ≤ 512 * numerator then 512 else 1024

/-- Number of upper-tail ranks affordable at error budget numerator/denominator. -/
def tail (numerator denominator : Nat) : Nat := ranks numerator denominator * numerator / denominator

def criticalIndex (numerator denominator : Nat) : Nat :=
  ranks numerator denominator - 1 - tail numerator denominator

/-- Each supported growth budget (at least 0.01/6) has a finite order statistic. -/
theorem supportedTail {a b : Nat} (hb : 0 < b) (hmin : b ≤ 600 * a) (hlt : a < b) :
    0 < tail a b ∧ tail a b < ranks a b := by
  unfold tail ranks
  split <;> exact ⟨Nat.div_pos (by omega) hb, (Nat.div_lt_iff_lt_mul hb).2 (by omega)⟩

/-- For an attainable tail, Rust's zero-based index exists and is the smallest
one whose remaining rank fraction meets the budget. The tail after the chosen
rank fits, whereas moving the threshold down by one rank overspends. -/
theorem criticalIndex_spec {a b : Nat} (hb : 0 < b)
    (hpos : 0 < tail a b) (hlt : tail a b < ranks a b) :
    criticalIndex a b < ranks a b - 1 ∧
    (ranks a b - (criticalIndex a b + 1)) * b ≤ ranks a b * a ∧
    ranks a b * a < (ranks a b - criticalIndex a b) * b := by
  have h₁ : ranks a b - (criticalIndex a b + 1) = tail a b := by
    unfold criticalIndex
    omega
  have h₂ : ranks a b - criticalIndex a b = tail a b + 1 := by
    unfold criticalIndex
    omega
  rw [h₁, h₂]
  refine ⟨by unfold criticalIndex; omega, Nat.div_mul_le_self _ _, ?_⟩
  exact (Nat.div_lt_iff_lt_mul hb).1 (Nat.lt_succ_self _)

end Hebel.Bootstrap
