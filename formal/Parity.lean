import Hebel
import ForecastScores
import TailRisk
import Liquidation
import Lean.Data.Json

/-! Rust's model tests consume the same examples. All score comparisons here are exact. -/
namespace Hebel.Parity
open ForecastScores

private structure ForecastCase where
  values : List Int
  bounds : List Int
  directionCounts : List Nat
  brierNumerators : List Nat
  calibrationSize : Nat
  correction : Nat
  deriving Lean.FromJson

private def agrees (c : ForecastCase) : Bool := Id.run do
  let sorted := c.values.mergeSort
  if h : 0 < sorted.length then
    let (lo, hi) := bandEndpoints sorted h
    let labels := c.values.map fun x => if x < 0 then .down else if x > 0 then .up else .flat
    let p := frequencies labels
    let n : Rat := c.values.length
    let scores := [.down, .flat, .up].map (brier p)
    return c.bounds == [lo, hi] &&
      [p.down, p.flat, p.up] == c.directionCounts.map (fun (k : Nat) => (k : Rat) / n) &&
      scores == c.brierNumerators.map (fun (k : Nat) => (k : Rat) / n^2) &&
      c.correction == conformalRank c.calibrationSize
  else
    return false

private def checkCases : Except String Bool := do
  let json ← Lean.Json.parse (include_str "forecast-cases.json")
  let cases ← Lean.fromJson? (α := List ForecastCase) json
  return !cases.isEmpty && cases.all agrees

#guard checkCases.toOption == some true

private structure TailCase where
  runs : List (Nat × Nat)  -- loss in percentage points, number of occurrences
  expected : Nat × Nat    -- numerator and denominator, in percentage points
  worst : Nat
  deriving Lean.FromJson

private def tailAgrees (c : TailCase) : Bool := Id.run do
  let xs := (c.runs.flatMap fun (loss, count) => List.replicate count (loss : Rat)).mergeSort
    (fun a b => decide (a ≥ b))
  if h : 0 < xs.length then
    return c.expected.2 > 0 && TailRisk.cvar99 xs h == (c.expected.1 : Rat) / c.expected.2 &&
      xs[0] == (c.worst : Rat)
  return false

private def checkTailCases : Except String Bool := do
  let json ← Lean.Json.parse (include_str "tail-cases.json")
  let cases ← Lean.fromJson? (α := List TailCase) json
  return !cases.isEmpty && cases.all tailAgrees

#guard checkTailCases.toOption == some true

private structure LiquidationCase where
  blocks : Nat
  hits : Nat
  probability : Nat × Nat
  alpha : Nat × Nat
  deriving Lean.FromJson

private def liquidationAgrees (c : LiquidationCase) : Bool :=
  let p := (c.probability.1 : Rat) / c.probability.2
  let alpha := (c.alpha.1 : Rat) / c.alpha.2
  c.hits < c.blocks && c.probability.2 > 0 && c.alpha.2 > 0 &&
    0 < p && p < 1 && 0 < alpha && alpha < 1 &&
    Liquidation.cdf (Liquidation.binomial p c.blocks) c.hits == alpha

private def checkLiquidationCases : Except String Bool := do
  let json ← Lean.Json.parse (include_str "liquidation-cases.json")
  let cases ← Lean.fromJson? (α := List LiquidationCase) json
  return !cases.isEmpty && cases.all liquidationAgrees

#guard checkLiquidationCases.toOption == some true

end Hebel.Parity
