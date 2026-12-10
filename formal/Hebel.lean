import Std

/-!
# Central forecast bands and conformal correction

Each occurrence of a value is a separate, equally weighted observation.
Counting inclusive comparisons also counts ties at the endpoints.
-/
namespace Hebel

/-- Every position in a contiguous slice passing the test contributes one success. -/
private theorem count_slice {xs : List α} (test : α → Bool) (start width : Nat)
    (fits : start + width ≤ xs.length)
    (pass : ∀ i (hi : i < xs.length), start ≤ i → i < start + width → test xs[i]) :
    width ≤ xs.countP test := by
  let slice := (xs.drop start).take width
  have size : slice.length = width := by simp [slice]; omega
  have allPass : slice.countP test = slice.length := by
    apply List.countP_eq_length.mpr
    intro x hx
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hx
    have bound : i < width := size ▸ hi
    simp only [slice, List.getElem_take, List.getElem_drop]
    apply pass <;> omega
  have sub := (List.take_sublist width (xs.drop start)).trans (List.drop_sublist start xs)
  exact size ▸ allPass ▸ sub.countP_le (p := test)

variable {α : Type} [LE α] [DecidableLE α]

/-- Ascending order, stated directly for the indices used by the engine. -/
def Sorted (xs : List α) : Prop :=
  ∀ (i j : Nat) (hi : i < xs.length) (hj : j < xs.length), i ≤ j → xs[i] ≤ xs[j]

/-- Zero-based lower and upper order statistics in the unadjusted band. -/
def bandIndices (n : Nat) : Nat × Nat :=
  (n / 10, n - 1 - n / 10)

def bandEndpoints (xs : List α) (nonempty : 0 < xs.length) : α × α :=
  (xs[(bandIndices xs.length).1]'(by dsimp [bandIndices]; omega),
   xs[(bandIndices xs.length).2]'(by dsimp [bandIndices]; omega))

def bandCount (xs : List α) (nonempty : 0 < xs.length) : Nat :=
  let band := bandEndpoints xs nonempty
  xs.countP fun x => decide (band.1 ≤ x ∧ x ≤ band.2)

/-- The band contains at least n − 2⌊n/10⌋ actual sample occurrences. -/
theorem empirical_band_count {xs : List α} (sorted : Sorted xs) (nonempty : 0 < xs.length) :
    xs.length - 2 * (xs.length / 10) ≤ bandCount xs nonempty := by
  unfold bandCount bandEndpoints bandIndices
  apply count_slice (start := xs.length / 10)
  · omega
  · intro i hi hlo hhi
    apply decide_eq_true
    constructor <;> apply sorted <;> omega

/-- For a uniformly drawn observation, P(lower ≤ X ≤ upper) ≥ 4/5. -/
theorem empirical_band_mass {xs : List α} (sorted : Sorted xs) (nonempty : 0 < xs.length) :
    4 * xs.length ≤ 5 * bandCount xs nonempty := by
  have := empirical_band_count sorted nonempty
  omega

/-- At most one tenth of the observations lie strictly beyond each endpoint separately. -/
theorem empirical_band_tails {xs : List α} (sorted : Sorted xs) (nonempty : 0 < xs.length) :
    let band := bandEndpoints xs nonempty
    xs.countP (fun x => decide (¬band.1 ≤ x)) ≤ xs.length / 10 ∧
      xs.countP (fun x => decide (¬x ≤ band.2)) ≤ xs.length / 10 := by
  let band := bandEndpoints xs nonempty
  let retained := xs.length - xs.length / 10
  have lower := count_slice (xs := xs) (fun x => decide (band.1 ≤ x))
    (xs.length / 10) retained (by dsimp [retained]; omega) (by
      intro i hi hlo _
      exact decide_eq_true (sorted _ i _ hi hlo))
  have upper := count_slice (xs := xs) (fun x => decide (x ≤ band.2))
    0 retained (by dsimp [retained]; omega) (by
      intro i hi _ hhi
      exact decide_eq_true (sorted i _ hi _ (by dsimp [retained] at hhi; dsimp [bandIndices]; omega)))
  have loTotal := List.length_eq_countP_add_countP (fun x => decide (band.1 ≤ x)) (l := xs)
  have hiTotal := List.length_eq_countP_add_countP (fun x => decide (x ≤ band.2)) (l := xs)
  simp only [decide_eq_true_eq] at loTotal hiTotal
  dsimp only [retained] at lower upper
  change xs.countP (fun x => decide (¬band.1 ≤ x)) ≤ xs.length / 10 ∧
      xs.countP (fun x => decide (¬x ≤ band.2)) ≤ xs.length / 10
  omega

/-- One-based order statistic in n calibration misses, rounded up. -/
def conformalRank (n : Nat) : Nat := (4 * (n + 1) + 4) / 5

/-- This is the least rank giving the target 4/5 mass in n+1 positions. -/
theorem conformalRank_le_iff (n k : Nat) :
    conformalRank n ≤ k ↔ 4 * (n + 1) ≤ 5 * k := by
  unfold conformalRank
  omega

private theorem conformalRank_fits {n : Nat} (h : 4 ≤ n) :
    0 < conformalRank n ∧ conformalRank n ≤ n := by
  unfold conformalRank
  omega

/-- Hold out one sorted miss. The correction is the kth smallest remaining miss. -/
def looCovered (misses : List α) (enough : 5 ≤ misses.length) (i : Fin misses.length) : Bool :=
  let k := conformalRank (misses.length - 1)
  let remaining := misses.eraseIdx i.val
  decide (misses[i.val] ≤ remaining[k - 1]'(by
    have := conformalRank_fits (n := misses.length - 1) (by omega)
    simp only [remaining, List.length_eraseIdx_of_lt i.isLt]
    dsimp [k]; omega))

/-- Every held-out rank strictly below the one-based cutoff is covered.
    The value at the cutoff after deletion comes from position k in the full list. -/
theorem looCovered_of_rank {misses : List α} (sorted : Sorted misses)
    (enough : 5 ≤ misses.length) (i : Fin misses.length)
    (early : i.val < conformalRank (misses.length - 1)) :
    looCovered misses enough i = true := by
  unfold looCovered
  dsimp only
  apply decide_eq_true
  rw [List.getElem_eraseIdx_of_ge _ (by omega)]
  apply sorted
  omega

/-- Conditional on the sorted misses, a uniformly chosen held-out position
    passes the leave-one-out threshold with probability at least 4/5.
    Uniformity of the held-out position is the stochastic assumption. -/
theorem conformal_coverage {misses : List α} (sorted : Sorted misses)
    (enough : 5 ≤ misses.length) :
    4 * misses.length ≤ 5 * (List.finRange misses.length).countP (looCovered misses enough) := by
  let k := conformalRank (misses.length - 1)
  have bounds := conformalRank_fits (n := misses.length - 1) (by omega)
  have count : k ≤ (List.finRange misses.length).countP (looCovered misses enough) := by
    apply count_slice (start := 0)
    · simp [k]; omega
    · intro i hi _ h
      apply looCovered_of_rank sorted
      simpa [List.getElem_finRange, k] using h
  have target := (conformalRank_le_iff (misses.length - 1) k).mp (Nat.le_refl k)
  omega

/-- Exact-arithmetic counterpart of Quantile::miss in src/model.rs. -/
def intervalMiss (lo hi value : Rat) : Rat := max (max (lo - value) (value - hi)) 0

theorem intervalMiss_nonneg (lo hi value : Rat) : 0 ≤ intervalMiss lo hi value := by
  grind [intervalMiss]

/-- Thresholding the held-out miss is exactly the inclusive test on the enlarged band. -/
theorem intervalMiss_le_iff (lo hi value correction : Rat) (nonneg : 0 ≤ correction) :
    intervalMiss lo hi value ≤ correction ↔
      lo - correction ≤ value ∧ value ≤ hi + correction := by
  grind [intervalMiss]

end Hebel
