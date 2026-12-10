import Std

/-! Exact finite-sample model for liquidation checks. Each exposed block has one
Bernoulli outcome with common hit probability p, independent of all other blocks.
Computations in this module use rational masses. -/
namespace Hebel.Liquidation

/-- Adding an independent block moves p times each count's mass to its successor.
The carry comes from the preceding count. -/
private def addBlock (p carry : Rat) : List Rat → List Rat
  | [] => [carry]
  | x :: xs => (carry + (1 - p) * x) :: addBlock p (p * x) xs

/-- Entry k is the probability of exactly k hit blocks after n independent blocks. -/
def binomial (p : Rat) : Nat → List Rat
  | 0 => [1]
  | n + 1 => addBlock p 0 (binomial p n)

private theorem addBlock_length (p carry : Rat) (xs : List Rat) :
    (addBlock p carry xs).length = xs.length + 1 := by
  induction xs generalizing carry <;> simp [addBlock, *]

private theorem addBlock_sum (p carry : Rat) (xs : List Rat) :
    (addBlock p carry xs).sum = carry + xs.sum := by
  induction xs generalizing carry with
  | nil => simp [addBlock]
  | cons x xs ih => simp only [addBlock, List.sum_cons, ih]; grind

private theorem addBlock_nonneg {p carry : Rat} (hp : 0 ≤ p) (hq : p ≤ 1) (hc : 0 ≤ carry)
    {xs : List Rat} (hx : ∀ x ∈ xs, 0 ≤ x) : ∀ y ∈ addBlock p carry xs, 0 ≤ y := by
  induction xs generalizing carry with
  | nil => simpa [addBlock] using hc
  | cons x xs ih =>
    have pos := hx x (by simp)
    have stay := Rat.mul_nonneg (a := 1-p) (by grind) pos
    have move := Rat.mul_nonneg hp pos
    intro y hy
    rcases List.mem_cons.mp hy with rfl | hy
    · grind only
    · exact ih move (fun z hz => hx z (by simp [hz])) _ hy

theorem binomial_length (p : Rat) (n : Nat) : (binomial p n).length = n + 1 := by
  induction n <;> simp [binomial, addBlock_length, *]

theorem binomial_total (p : Rat) (n : Nat) : (binomial p n).sum = 1 := by
  induction n <;> simp [binomial, addBlock_sum, *, Rat.zero_add, Rat.add_zero]

theorem binomial_nonneg {p : Rat} (hp : 0 ≤ p) (hq : p ≤ 1) (n : Nat) :
    ∀ x ∈ binomial p n, 0 ≤ x := by
  induction n with
  | zero => simp [binomial]; decide
  | succ n ih => exact addBlock_nonneg hp hq Rat.le_refl ih

/-- Inclusive lower-tail probability at the observed number of hits. -/
def cdf (masses : List Rat) (hits : Nat) : Rat := (masses.take (hits + 1)).sum

def eventMass : List Rat → (Nat → Bool) → Rat
  | [], _ => 0
  | x :: xs, event => (if event 0 then x else 0) + eventMass xs (fun k => event (k + 1))

private theorem empty_event (xs : List Rat) : eventMass xs (fun _ => false) = 0 := by
  induction xs <;> simp [eventMass, *, Rat.zero_add]

/-- The inclusive CDF is the probability mass of the event H ≤ k. -/
theorem cdf_eq_eventMass (xs : List Rat) (k : Nat) :
    cdf xs k = eventMass xs (fun i => decide (i ≤ k)) := by
  induction xs generalizing k with
  | nil => rfl
  | cons x xs ih =>
    cases k with
    | zero => simp [cdf, eventMass, empty_event, Rat.add_zero]
    | succ k =>
      change x + cdf xs k = _
      simp [eventMass, ih k]

/-- The probability of seeing a lower-tail p-value at most α is at most α.
The more general max(α, 0) bound permits induction through negative residual budgets. -/
private theorem cdf_test_bound (xs : List Rat) (hn : ∀ x ∈ xs, 0 ≤ x) (alpha : Rat) :
    eventMass xs (fun k => decide (cdf xs k ≤ alpha)) ≤ max alpha 0 := by
  induction xs generalizing alpha with
  | nil => change 0 ≤ max alpha 0; grind
  | cons x xs ih =>
    have hx := hn x (by simp)
    have tail := ih (fun y hy => hn y (by simp [hy])) (alpha - x)
    have event : (fun k => decide (cdf (x :: xs) (k + 1) ≤ alpha)) =
        (fun k => decide (cdf xs k ≤ alpha - x)) := by
      funext k
      have step : cdf (x :: xs) (k + 1) = x + cdf xs k := rfl
      rw [step]
      grind
    simp only [eventMass, event]
    have first : cdf (x :: xs) 0 = x := Rat.add_zero _
    simp only [first, decide_eq_true_eq]
    split <;> grind

/-- If the data are drawn from this binomial law, inverting F_p(H) ≤ α has
false-exclusion probability at most α, including ties at the boundary. -/
theorem binomial_test_level {p alpha : Rat} (hp : 0 ≤ p) (hq : p ≤ 1)
    (ha : 0 ≤ alpha) (n : Nat) :
    eventMass (binomial p n) (fun k => decide (cdf (binomial p n) k ≤ alpha)) ≤ alpha := by
  have := cdf_test_bound _ (binomial_nonneg hp hq n) alpha
  grind only [Rat.max_def]

/-- The extra observation either stays in the same bin or moves in from one below. -/
private theorem prefix_addBlock (p carry : Rat) (xs : List Rat) (i : Nat) :
    ((addBlock p carry xs).take (i+1)).sum =
      carry + (1-p) * (xs.take (i+1)).sum + p * (xs.take i).sum := by
  induction xs generalizing i carry with
  | nil => simp [addBlock, Rat.add_zero, Rat.mul_zero]
  | cons x xs ih =>
    cases i with
    | zero => simp [addBlock, Rat.add_zero, Rat.mul_zero]
    | succ i =>
      change carry + (1-p)*x + ((addBlock p (p*x) xs).take (i+1)).sum =
        carry + (1-p)*(x + (xs.take (i+1)).sum) + p*(x + (xs.take i).sum)
      rw [ih]
      grind only

private theorem prefix_grows {xs : List Rat} (h : ∀ x ∈ xs, 0 ≤ x) (i : Nat) :
    (xs.take i).sum ≤ (xs.take (i+1)).sum := by
  induction xs generalizing i with
  | nil => simp
  | cons x xs ih =>
    cases i with
    | zero => simpa [Rat.add_zero] using h x (by simp)
    | succ i =>
      exact Rat.add_le_add_left.mpr (ih (fun y hy => h y (by simp [hy])) i)

/-- Increasing the common block hit probability decreases the entire lower tail. -/
theorem cdf_antitone {p q : Rat} (hp : 0 ≤ p) (pq : p ≤ q) (hq : q ≤ 1) (n k : Nat) :
    cdf (binomial q n) k ≤ cdf (binomial p n) k := by
  suffices all : ∀ i, ((binomial q n).take i).sum ≤ ((binomial p n).take i).sum from all (k+1)
  induction n with
  | zero => intro i; exact Rat.le_refl
  | succ n ih =>
    intro i
    cases i with
    | zero => exact Rat.le_refl
    | succ i =>
      simp only [binomial, prefix_addBlock, Rat.zero_add]
      have hstay := Rat.mul_le_mul_of_nonneg_left (ih (i+1)) (c := 1-q) (by grind only)
      have hmove := Rat.mul_le_mul_of_nonneg_left (ih i) (Rat.le_trans hp pq)
      have gap := prefix_grows (binomial_nonneg hp (Rat.le_trans pq hq) n) i
      have prod := Rat.mul_nonneg (a := q-p) (b := ((binomial p n).take (i+1)).sum -
          ((binomial p n).take i).sum) (by grind only) (by grind only)
      grind only

private theorem eventMass_mono {xs : List Rat} (hn : ∀ x ∈ xs, 0 ≤ x)
    (a b : Nat → Bool) (sub : ∀ k, a k → b k) : eventMass xs a ≤ eventMass xs b := by
  induction xs generalizing a b with
  | nil => exact Rat.le_refl
  | cons x xs ih =>
    have hx := hn x (by simp)
    have tail := ih (fun y hy => hn y (by simp [hy]))
      (fun k => a (k+1)) (fun k => b (k+1)) (fun k => sub (k+1))
    have head := sub 0
    simp only [eventMass]
    split <;> split <;> grind only

/-- An upper endpoint is conservative whenever it is 1 or its exact CDF is
already ≤ α. The strict miss event p > U(H) has mass at most α. -/
theorem upper_bound_coverage {p alpha : Rat} (hp : 0 ≤ p) (hq : p ≤ 1) (ha : 0 ≤ alpha)
    (n : Nat) (upper : Nat → Rat)
    (boundary : ∀ k, upper k = 1 ∨
      (0 ≤ upper k ∧ cdf (binomial (upper k) n) k ≤ alpha)) :
    eventMass (binomial p n) (fun k => decide (upper k < p)) ≤ alpha := by
  apply Rat.le_trans _ (binomial_test_level hp hq ha n)
  apply eventMass_mono (binomial_nonneg hp hq n)
  intro k hit
  have above := of_decide_eq_true hit
  rcases boundary k with one | ⟨hu, tail⟩
  · grind only
  · exact decide_eq_true (Rat.le_trans (cdf_antitone hu (Rat.le_of_lt above) hq n k) tail)

/-- A conservative CDF at the configured cap also controls false acceptance.
The numerical implementation only needs an upper bound on the exact CDF;
it need not compute an inverse accurate to the last bit. -/
theorem conservative_gate_level {cap p alpha : Rat} (hc : 0 ≤ cap) (unsafeCap : cap < p)
    (hp : p ≤ 1) (ha : 0 ≤ alpha) (n : Nat) (surrogate : Nat → Rat)
    (up : ∀ k, cdf (binomial cap n) k ≤ surrogate k) :
    eventMass (binomial p n) (fun k => decide (surrogate k ≤ alpha)) ≤ alpha := by
  have pos := Rat.le_trans hc (Rat.le_of_lt unsafeCap)
  apply Rat.le_trans _ (binomial_test_level pos hp ha n)
  apply eventMass_mono (binomial_nonneg pos hp n)
  intro k accepted
  exact decide_eq_true (Rat.le_trans (cdf_antitone hc (Rat.le_of_lt unsafeCap) hp n k)
    (Rat.le_trans (up k) (of_decide_eq_true accepted)))

private theorem zero_cdf_step (p : Rat) (xs : List Rat) (h : xs ≠ []) :
    cdf (addBlock p 0 xs) 0 = (1-p) * cdf xs 0 := by
  cases xs with
  | nil => contradiction
  | cons x xs => simp [cdf, addBlock, Rat.zero_add, Rat.add_zero]

theorem zero_hit_cdf (p : Rat) (n : Nat) : cdf (binomial p n) 0 = (1-p)^n := by
  induction n with
  | zero => simp [binomial, cdf, Rat.add_zero]
  | succ n ih =>
    have len := binomial_length p n
    have ne : binomial p n ≠ [] := by intro nil; simp [nil] at len
    rw [binomial, zero_cdf_step p _ ne, ih, Rat.pow_succ, Rat.mul_comm]

private theorem pow_strict {a b : Rat} (ha : 0 ≤ a) (lt : a < b) (n : Nat) :
    a^(n+1) < b^(n+1) := by
  induction n with
  | zero => simpa using lt
  | succ n ih =>
    have right := Rat.mul_le_mul_of_nonneg_right (Rat.le_of_lt ih) ha
    have pos : 0 < b := by grind
    have left := Rat.mul_lt_mul_of_pos_left lt (Rat.pow_pos (n := n+1) pos)
    rw [Rat.pow_succ _ (n+1), Rat.pow_succ _ (n+1)]
    grind only

/-- For at least one block, the chance of no hits strictly decreases with p. -/
theorem zero_hit_strict {p q : Rat} (lt : p < q) (hq : q ≤ 1) {n : Nat} (hn : 0 < n) :
    cdf (binomial q n) 0 < cdf (binomial p n) 0 := by
  cases n with
  | zero => omega
  | succ n => rw [zero_hit_cdf, zero_hit_cdf]; apply pow_strict <;> grind

/-- For a zero-hit endpoint u satisfying the exact inversion equation, the risk
gate passes equality. It rejects a cap precisely when its zero-hit probability
is strictly greater than α. -/
theorem zero_hit_gate {u cap alpha : Rat} {n : Nat} (hn : 0 < n) (hu : u ≤ 1)
    (hc : cap ≤ 1) (root : (1-u)^n = alpha) :
    (u ≤ cap ↔ (1-cap)^n ≤ alpha) ∧ (cap < u ↔ alpha < (1-cap)^n) := by
  have a (h : cap < u) := zero_hit_strict h hu hn
  have b (h : u < cap) := zero_hit_strict h hc hn
  simp only [zero_hit_cdf, root] at a b
  grind

end Hebel.Liquidation
