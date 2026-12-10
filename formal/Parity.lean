import Hebel
import ForecastScores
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

end Hebel.Parity
