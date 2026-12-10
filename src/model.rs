//! Forecasts and candidate outcomes are learned from the same completed market paths.
use crate::{
    analysis::{Context, SemanticContext},
    config::{Config, LeverageMode},
    decision::{self, Block, Bootstrap, Estimate, Limits},
    economics::EventKind,
    market::Quote,
    paper::{Outcome, Plan, Side, Trade},
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const HISTORY_LIMIT: usize = 512;
const SEMANTIC_HISTORY_LIMIT: usize = 4096;
const PATH_STEPS: usize = 4;
const MATCH_DISTANCE: f64 = 0.55;
const FORECAST_NEIGHBORS: usize = 64;
const DECISION_NEIGHBORS: usize = 160;
const FORECAST_REVISION: u32 = 2;
const MIN_CALIBRATION_ERRORS: usize = 20;
const CALIBRATION_WINDOW: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Mode {
    Technical,
    Semantic,
    Combined,
}

impl Mode {
    pub const ALL: [Self; 3] = [Self::Technical, Self::Semantic, Self::Combined];

    fn index(self) -> usize {
        match self {
            Self::Technical => 0,
            Self::Semantic => 1,
            Self::Combined => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Technical => "Technical",
            Self::Semantic => "Semantic",
            Self::Combined => "Combined",
        }
    }
}

fn effect_distance(left: Option<f64>, right: Option<f64>) -> f64 {
    match (left, right) {
        (Some(a), Some(b)) => (a - b).abs() / 2.,
        (None, None) => 0.,
        _ => 1.,
    }
}

fn market_distance(a: [Option<f64>; 6], b: [Option<f64>; 6]) -> f64 {
    let d: [f64; 6] = std::array::from_fn(|i| effect_distance(a[i], b[i]));
    // Trend, volatility, trade flow and derivatives each contribute one block.
    (d[0] + d[1] + (d[2] + d[3]) / 2. + (d[4] + d[5]) / 2.) / 4.
}

fn economic_distance(a: SemanticContext, b: SemanticContext) -> Option<f64> {
    let mut total = 0.;
    let mut compared = 0;
    let mut overlap = false;
    for (x, y) in a
        .scopes
        .into_iter()
        .flatten()
        .zip(b.scopes.into_iter().flatten())
    {
        if x.is_some() || y.is_some() {
            total += effect_distance(x, y);
            compared += 1;
            overlap |= x.is_some() && y.is_some();
        }
    }
    overlap.then(|| total / compared as f64)
}

fn category_tier<T: PartialEq>(query: Option<T>, historical: Option<T>) -> u8 {
    match (query, historical) {
        (None, _) => 0,
        (Some(query), Some(historical)) if query == historical => 0,
        (Some(_), None) => 1,
        (Some(_), Some(_)) => 2,
    }
}

fn event_kind(context: Context) -> Option<EventKind> {
    context.semantic.and_then(|semantic| semantic.dominant_kind)
}

fn match_rank(mode: Mode, a: Context, b: Context, semantic_weight: f64) -> Option<(u8, f64)> {
    let technical = || {
        Some((
            category_tier(a.market_regime, b.market_regime),
            market_distance(a.market?, b.market?),
        ))
    };
    let economic = || {
        Some((
            category_tier(event_kind(a), event_kind(b)),
            economic_distance(a.semantic?, b.semantic?)?,
        ))
    };
    match mode {
        Mode::Technical => technical(),
        Mode::Semantic => economic(),
        Mode::Combined if a.semantic.is_none() => technical(),
        Mode::Combined => {
            let (market_tier, market_distance) = technical()?;
            let (event_tier, event_distance) = economic()?;
            (market_distance <= MATCH_DISTANCE && event_distance <= MATCH_DISTANCE).then(|| {
                (
                    market_tier + event_tier,
                    (1. - semantic_weight) * market_distance + semantic_weight * event_distance,
                )
            })
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
struct Scores {
    n: u64,
    brier_sum: f64,
    covered: u64,
    #[serde(default)]
    interval_comparison: IntervalComparison,
}

impl Scores {
    fn record(&mut self, forecast: Prediction, path: Path, compare_intervals: bool) -> f64 {
        let last = PATH_STEPS - 1;
        let outcome = path[last];
        self.n += 1;
        let brier = forecast.brier(outcome);
        self.brier_sum += brier;
        let raw = forecast.raw[last];
        self.covered += u64::from(raw.miss(outcome) == 0.);
        if let Some(adjusted) = forecast.adjusted.filter(|_| compare_intervals) {
            self.interval_comparison
                .record(raw, adjusted[last], outcome);
        }
        brier
    }

    fn summary(self) -> ScoreSummary {
        ScoreSummary {
            count: self.n,
            brier: (self.n > 0).then(|| self.brier_sum / self.n as f64),
            coverage80: (self.n > 0).then(|| self.covered as f64 / self.n as f64),
            interval_comparison: self.interval_comparison.summary(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
struct IntervalComparison {
    count: u64,
    raw_covered: u64,
    adjusted_covered: u64,
    raw_score: f64,
    adjusted_score: f64,
}

impl IntervalComparison {
    fn record(&mut self, raw: Quantile, adjusted: Quantile, outcome: f64) {
        self.count += 1;
        self.raw_covered += u64::from(raw.miss(outcome) == 0.);
        self.adjusted_covered += u64::from(adjusted.miss(outcome) == 0.);
        self.raw_score += raw.interval_score(outcome);
        self.adjusted_score += adjusted.interval_score(outcome);
    }

    fn summary(self) -> Option<IntervalSummary> {
        let n = self.count as f64;
        (self.count > 0).then(|| IntervalSummary {
            count: self.count,
            raw_coverage80: self.raw_covered as f64 / n,
            adjusted_coverage80: self.adjusted_covered as f64 / n,
            raw_interval_score_bps: self.raw_score / n,
            adjusted_interval_score_bps: self.adjusted_score / n,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct IntervalSummary {
    pub count: u64,
    pub raw_coverage80: f64,
    pub adjusted_coverage80: f64,
    pub raw_interval_score_bps: f64,
    pub adjusted_interval_score_bps: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ScoreSummary {
    pub count: u64,
    pub brier: Option<f64>,
    pub coverage80: Option<f64>,
    pub interval_comparison: Option<IntervalSummary>,
}

// Each mode has its own forecast availability. Accumulate both losses on
// precisely the same completed windows before calculating relative skill.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
struct MatchedBrier {
    count: u64,
    model_sum: f64,
    reference_sum: f64,
}

impl MatchedBrier {
    fn record(&mut self, model_loss: f64, reference_loss: f64) {
        self.count += 1;
        self.model_sum += model_loss;
        self.reference_sum += reference_loss;
    }

    fn summary(self) -> Option<ReferenceComparison> {
        (self.count > 0).then(|| ReferenceComparison {
            count: self.count,
            model_brier: self.model_sum / self.count as f64,
            reference_brier: self.reference_sum / self.count as f64,
            brier_skill: (self.reference_sum > 0.)
                .then(|| 1. - self.model_sum / self.reference_sum),
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ReferenceComparison {
    pub count: u64,
    pub model_brier: f64,
    pub reference_brier: f64,
    pub brier_skill: Option<f64>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Evaluation {
    pub mode: Mode,
    pub vs_zero_drift: Option<ReferenceComparison>,
    pub all: ScoreSummary,
    pub paired: ScoreSummary,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct BaselineEvaluation {
    pub all: ScoreSummary,
    pub paired: ScoreSummary,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub struct Stats {
    pub n: u64,
    pub mean_bps: f64,
    pub wins: u64,
    pub liquidations: u64,
}

impl Stats {
    fn add(&mut self, outcome: CandidateOutcome) {
        self.n += 1;
        let delta = outcome.bps - self.mean_bps;
        self.mean_bps += delta / self.n as f64;
        self.wins += u64::from(outcome.bps > 0.);
        self.liquidations += u64::from(outcome.liquidated);
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
struct CandidateOutcome {
    bps: f64,
    liquidated: bool,
    filled: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
struct Scenario {
    normal: CandidateOutcome,
    stressed: CandidateOutcome,
}

/// Paper execution tests on completed market windows. A pair is the same plan
/// under normal and stressed costs; several pairs can share one price path.
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub struct TrialCoverage {
    windows: u64,
    complete_pairs: u64,
    incomplete_pairs: u64,
    normal_fills: u64,
    stressed_fills: u64,
    normal_liquidations: u64,
    stressed_liquidations: u64,
}

impl TrialCoverage {
    fn record(&mut self, scenarios: &[Option<Scenario>]) {
        self.windows += 1;
        for scenario in scenarios {
            let Some(s) = scenario else {
                self.incomplete_pairs += 1;
                continue;
            };
            self.complete_pairs += 1;
            self.normal_fills += u64::from(s.normal.filled);
            self.stressed_fills += u64::from(s.stressed.filled);
            self.normal_liquidations += u64::from(s.normal.liquidated);
            self.stressed_liquidations += u64::from(s.stressed.liquidated);
        }
    }
}

type Path = [f64; PATH_STEPS];

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Observation {
    context: Context,
    path: Path,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scenarios: Option<Vec<Option<Scenario>>>,
}

#[derive(Clone, Copy)]
struct Prediction {
    probabilities: [f64; 3],
    raw: [Quantile; PATH_STEPS],
    adjusted: Option<[Quantile; PATH_STEPS]>,
}

impl Prediction {
    fn brier(self, terminal_return: f64) -> f64 {
        let category = direction(terminal_return);
        self.probabilities
            .iter()
            .enumerate()
            .map(|(i, p)| (p - f64::from(i == category)).powi(2))
            .sum()
    }
}

fn direction(return_bps: f64) -> usize {
    if return_bps < 0. {
        0
    } else if return_bps > 0. {
        2
    } else {
        1
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Quantile {
    pub lower_bps: f64,
    pub median_bps: f64,
    pub upper_bps: f64,
}

impl Quantile {
    fn miss(self, value: f64) -> f64 {
        (self.lower_bps - value).max(value - self.upper_bps).max(0.)
    }

    fn interval_score(self, value: f64) -> f64 {
        self.upper_bps - self.lower_bps + 10. * self.miss(value)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct CalibrationWindow {
    misses: VecDeque<Path>,
}

impl CalibrationWindow {
    fn update(&mut self, forecast: Prediction, actual: Path) {
        if self.misses.len() == CALIBRATION_WINDOW {
            self.misses.pop_front();
        }
        // Opposite finite extremes can have an unrepresentable distance.
        // MAX is the stored calibration score for that case.
        self.misses.push_back(std::array::from_fn(|i| {
            forecast.raw[i].miss(actual[i]).min(f64::MAX)
        }));
    }

    fn adjust(&self, raw: [Quantile; PATH_STEPS]) -> Option<[Quantile; PATH_STEPS]> {
        let n = self.misses.len();
        if n < MIN_CALIBRATION_ERRORS {
            return None;
        }
        let rank = (4 * (n + 1)).div_ceil(5);
        Some(std::array::from_fn(|i| {
            let mut misses: Vec<_> = self.misses.iter().map(|past| past[i]).collect();
            let (_, correction, _) = misses.select_nth_unstable_by(rank - 1, f64::total_cmp);
            // A rounded positive miss can equal the cutoff even when the exact
            // distance is slightly larger. Widen the radius before adding it:
            // moving the resulting endpoint by one ULP can fail at cancellation.
            // MAX.next_up() covers the full range of finite observations.
            let radius = if *correction > 0. {
                correction.next_up()
            } else {
                0.
            };
            Quantile {
                lower_bps: (raw[i].lower_bps - radius).max(f64::MIN),
                upper_bps: (raw[i].upper_bps + radius).min(f64::MAX),
                median_bps: raw[i].median_bps,
            }
        }))
    }
}

#[derive(Debug, Serialize)]
pub struct Forecast {
    pub samples: usize,
    pub seconds: [f64; PATH_STEPS],
    pub p_down: f64,
    pub p_flat: f64,
    pub p_up: f64,
    pub up_interval_95: [f64; 2],
    pub quantiles: [Quantile; PATH_STEPS],
    pub adjusted_quantiles80: Option<[Quantile; PATH_STEPS]>,
    pub calibration_samples: usize,
    pub calibration_minimum: usize,
    pub paths_bps: Vec<Path>,
}

fn empirical_band80(sorted: &[f64]) -> Quantile {
    let n = sorted.len();
    // Drop at most one tenth of the empirical mass from each end.
    let tail = n / 10;
    Quantile {
        lower_bps: sorted[tail],
        median_bps: sorted[(n - 1) / 2].midpoint(sorted[n / 2]),
        upper_bps: sorted[n - 1 - tail],
    }
}

fn wilson(probability: f64, samples: usize) -> [f64; 2] {
    let n = samples as f64;
    let z = 1.96_f64;
    let denominator = 1. + z * z / n;
    let center = (probability + z * z / (2. * n)) / denominator;
    let radius =
        z * ((probability * (1. - probability) + z * z / (4. * n)) / n).sqrt() / denominator;
    [(center - radius).max(0.), (center + radius).min(1.)]
}

impl Forecast {
    fn from_paths(
        paths_bps: Vec<Path>,
        horizon_secs: i64,
        calibration: &CalibrationWindow,
    ) -> Self {
        let mut counts = [0; 3];
        for path in &paths_bps {
            counts[direction(path[PATH_STEPS - 1])] += 1;
        }
        let samples = paths_bps.len();
        let probs = counts.map(|count| count as f64 / samples as f64);
        let quantiles = std::array::from_fn(|i| {
            let mut values: Vec<_> = paths_bps.iter().map(|path| path[i]).collect();
            values.sort_by(f64::total_cmp);
            empirical_band80(&values)
        });
        Self {
            samples,
            seconds: std::array::from_fn(|i| {
                (i + 1) as f64 * horizon_secs as f64 / PATH_STEPS as f64
            }),
            p_down: probs[0],
            p_flat: probs[1],
            p_up: probs[2],
            up_interval_95: wilson(probs[2], samples),
            adjusted_quantiles80: calibration.adjust(quantiles),
            calibration_samples: calibration.misses.len(),
            calibration_minimum: MIN_CALIBRATION_ERRORS,
            quantiles,
            paths_bps,
        }
    }

    fn prediction(&self) -> Prediction {
        Prediction {
            probabilities: [self.p_down, self.p_flat, self.p_up],
            raw: self.quantiles,
            adjusted: self.adjusted_quantiles80,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Choice {
    pub plan: Plan,
    pub stats: Stats,
    pub lower_bps: f64,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Limits>,
}

#[derive(Debug, Serialize)]
pub struct MatchSummary {
    pub selected: usize,
    pub same_regime: Option<usize>,
    pub same_event_kind: Option<usize>,
}

impl MatchSummary {
    fn new(mode: Mode, context: Context, cases: &[&Observation]) -> Self {
        Self {
            selected: cases.len(),
            same_regime: context
                .market_regime
                .filter(|_| mode != Mode::Semantic)
                .map(|regime| {
                    cases
                        .iter()
                        .filter(|case| case.context.market_regime == Some(regime))
                        .count()
                }),
            same_event_kind: event_kind(context)
                .filter(|_| mode != Mode::Technical)
                .map(|kind| {
                    cases
                        .iter()
                        .filter(|case| event_kind(case.context) == Some(kind))
                        .count()
                }),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Assessment {
    pub mode: Mode,
    pub forecast: Option<Forecast>,
    pub matches: MatchSummary,
    pub decision: &'static str,
    pub reason: &'static str,
    pub choice: Option<Choice>,
    pub effective_blocks: Option<f64>,
    pub execution_cases: usize,
}

struct Trial {
    trade: Trade,
    result: Option<CandidateOutcome>,
}

impl Trial {
    fn new(plan: Plan, now: i64) -> Self {
        Self {
            trade: Trade::new(plan, now),
            result: None,
        }
    }

    fn advance(&mut self, quote: Quote, now: i64, config: &Config) {
        if self.result.is_none() {
            self.result = match self.trade.advance(quote, now, config) {
                Outcome::Pending => None,
                Outcome::Rejected(_) => Some(CandidateOutcome::default()),
                Outcome::Closed(closed) => Some(CandidateOutcome {
                    bps: closed.net / closed.plan.notional * 10_000.,
                    liquidated: closed.reason == "liquidation",
                    filled: true,
                }),
            };
        }
    }
}

struct Trials {
    normal: Trial,
    stressed: Trial,
}

impl Trials {
    fn result(&self) -> Option<Scenario> {
        Some(Scenario {
            normal: self.normal.result?,
            stressed: self.stressed.result?,
        })
    }
}

struct ScoredPlan {
    plan: Plan,
    stats: Stats,
    growth: Estimate,
    effective_blocks: f64,
    cvar99: f64,
    worst_loss: f64,
    hit_blocks: usize,
    exposed_blocks: usize,
}

struct Sampling {
    context: Context,
    start_ms: i64,
    mid: f64,
    path: Path,
    step: usize,
    trials: Vec<Trials>,
    stress_config: Config,
    predictions: [Option<Prediction>; 3],
    baseline: Option<Prediction>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Baseline {
    #[serde(default)]
    by_mode: [MatchedBrier; 3],
    calibration: CalibrationWindow,
    all: Scores,
    paired: Scores,
}

#[derive(Default)]
pub struct Model {
    history: VecDeque<Observation>,
    semantic_history: VecDeque<Observation>,
    sampling: Option<Sampling>,
    last_sample: i64,
    pub completed: u64,
    pub rejected: u64,
    pub discarded: u64,
    pub trial_coverage: TrialCoverage,
    scores: [Scores; 3],
    paired_scores: [Scores; 3],
    calibration: [CalibrationWindow; 3],
    baseline: Baseline,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ModelCheckpoint {
    #[serde(default, rename = "matching_revision")]
    forecast_revision: u32,
    history: VecDeque<Observation>,
    #[serde(default)]
    semantic_history: Option<VecDeque<Observation>>,
    last_sample: i64,
    completed: u64,
    rejected: u64,
    discarded: u64,
    #[serde(default)]
    trial_coverage: TrialCoverage,
    scores: [Scores; 3],
    paired_scores: [Scores; 3],
    #[serde(default)]
    calibration: [CalibrationWindow; 3],
    #[serde(default)]
    baseline: Option<Baseline>,
}

pub fn candidate_plans(c: &Config) -> impl Iterator<Item = Plan> + '_ {
    let leverage = match c.decision.leverage_mode {
        LeverageMode::Adaptive => &c.leverage_grid,
        LeverageMode::Fixed => std::slice::from_ref(&c.decision.fixed_leverage),
    };
    let notionals = if c.decision.notional_grid.is_empty() {
        std::slice::from_ref(&c.sample_notional)
    } else {
        &c.decision.notional_grid
    };
    leverage.iter().copied().flat_map(move |leverage| {
        c.stop_bps
            .iter()
            .copied()
            .filter(move |stop| {
                *stop < 10_000. / leverage - c.maintenance_bps - c.fee_bps - c.slippage_bps
            })
            .flat_map(move |stop_bps| {
                c.take_bps.iter().copied().flat_map(move |take_bps| {
                    [Side::Long, Side::Short].into_iter().flat_map(move |side| {
                        notionals.iter().copied().map(move |notional| Plan {
                            side,
                            leverage,
                            stop_bps,
                            take_bps,
                            notional,
                            horizon_secs: c.horizon_secs,
                        })
                    })
                })
            })
    })
}

fn admissible_size(plan: Plan, equity: f64, quote: Quote, c: &Config, spread: f64) -> bool {
    let factor = c.decision.cost_stress_factor;
    let planned_loss =
        (plan.stop_bps + 2. * factor * (c.fee_bps + c.slippage_bps) + spread) / 10_000.;
    let available = if plan.side == Side::Long {
        quote.book.ask * quote.book.ask_qty
    } else {
        quote.book.bid * quote.book.bid_qty
    };
    plan.notional >= 5.
        && plan.notional
            <= (equity * c.risk_fraction / planned_loss)
                .min(equity * c.max_margin_fraction * plan.leverage)
                .min(available * c.max_top_fraction * 0.99)
                .min(c.decision.max_notional)
}

struct ExecutionEvidence<'a> {
    observations: &'a [(usize, &'a Observation)],
    sizes: &'a [usize],
    min_effective_blocks: f64,
    equity: f64,
    min_fills: u64,
}

impl ExecutionEvidence<'_> {
    fn score(&self, index: usize, plan: Plan, bootstrap: &mut Bootstrap) -> Option<ScoredPlan> {
        let account_scale = plan.notional / self.equity / 10_000.;
        let mut stats = Stats::default();
        let mut losses = Vec::with_capacity(self.observations.len());
        let mut blocks: Vec<_> = self
            .sizes
            .iter()
            .map(|&observations| Block {
                observations,
                ..Block::default()
            })
            .collect();
        let (mut normal_fills, mut stressed_fills) = (0, 0);
        for &(block, observation) in self.observations {
            let scenario = observation.scenarios.as_ref()?[index]?;
            normal_fills += u64::from(scenario.normal.filled);
            stressed_fills += u64::from(scenario.stressed.filled);
            stats.add(scenario.normal);
            let account_return = account_scale * scenario.normal.bps.min(scenario.stressed.bps);
            if !account_return.is_finite() || account_return <= -1. {
                return None;
            }
            losses.push((-account_return).max(0.));
            blocks[block].growth_sum += account_return.ln_1p();
            blocks[block].executed +=
                usize::from(scenario.normal.filled || scenario.stressed.filled);
            blocks[block].liquidated |= scenario.normal.liquidated || scenario.stressed.liquidated;
        }
        let exposures: Vec<_> = blocks
            .iter()
            .filter_map(|block| (block.executed > 0).then_some(block.executed))
            .collect();
        let effective_blocks = decision::effective_blocks(&exposures);
        if normal_fills.min(stressed_fills) < self.min_fills
            || effective_blocks < self.min_effective_blocks
        {
            return None;
        }
        let growth = bootstrap.add(&blocks);
        let (cvar99, worst_loss) = decision::tail_losses(&mut losses);
        Some(ScoredPlan {
            plan,
            stats,
            growth,
            effective_blocks,
            cvar99,
            worst_loss,
            hit_blocks: blocks.iter().filter(|block| block.liquidated).count(),
            exposed_blocks: exposures.len(),
        })
    }
}

impl Model {
    pub fn warm_start(mut self) -> Self {
        self.sampling = None;
        self.last_sample = 0;
        self.completed = 0;
        self.rejected = 0;
        self.discarded = 0;
        self.trial_coverage = TrialCoverage::default();
        self.scores = [Scores::default(); 3];
        self.paired_scores = [Scores::default(); 3];
        self.baseline.by_mode = [MatchedBrier::default(); 3];
        self.baseline.all = Scores::default();
        self.baseline.paired = Scores::default();
        self
    }

    pub fn into_checkpoint(self) -> ModelCheckpoint {
        ModelCheckpoint {
            forecast_revision: FORECAST_REVISION,
            history: self.history,
            semantic_history: Some(self.semantic_history),
            last_sample: self.last_sample,
            completed: self.completed,
            rejected: self.rejected,
            discarded: self.discarded,
            trial_coverage: self.trial_coverage,
            scores: self.scores,
            paired_scores: self.paired_scores,
            calibration: self.calibration,
            baseline: Some(self.baseline),
        }
    }

    pub fn resume(mut saved: ModelCheckpoint, config: &Config) -> Result<Self> {
        ensure!(
            saved.forecast_revision <= FORECAST_REVISION,
            "checkpoint uses an unknown forecast model"
        );
        let planned = candidate_plans(config).count();
        let valid_observation = |o: &Observation| {
            o.path.iter().all(|value| value.is_finite())
                && o.scenarios.as_ref().is_none_or(|scenarios| {
                    o.started_ms.is_some_and(|time| time >= 0)
                        && scenarios.len() == planned
                        && scenarios
                            .iter()
                            .flatten()
                            .flat_map(|s| [s.normal, s.stressed])
                            .all(|outcome| {
                                outcome.bps.is_finite() && (!outcome.liquidated || outcome.filled)
                            })
                })
        };
        ensure!(
            saved.history.len() <= HISTORY_LIMIT && saved.history.iter().all(valid_observation),
            "checkpoint contains invalid observations for the configured simulation grid"
        );
        let mut baseline = saved.baseline.take().unwrap_or_default();
        let scoped_history = saved.semantic_history.is_some();
        let semantic_history = saved.semantic_history.unwrap_or_default();
        let mut ids = std::collections::BTreeSet::new();
        ensure!(
            semantic_history.len() <= SEMANTIC_HISTORY_LIMIT
                && semantic_history.iter().all(|o| valid_observation(o)
                    && o.context
                        .semantic
                        .is_some_and(|s| ids.insert(s.dominant_event))),
            "invalid semantic history in checkpoint"
        );
        if !scoped_history {
            // Previous semantic forecasts used an unscoped aggregate with no event identity.
            for mode in [Mode::Semantic, Mode::Combined] {
                baseline.by_mode[mode.index()] = MatchedBrier::default();
                saved.scores[mode.index()] = Scores::default();
                saved.calibration[mode.index()] = CalibrationWindow::default();
            }
            saved.paired_scores = [Scores::default(); 3];
            baseline.paired = Scores::default();
        }
        if saved.forecast_revision < FORECAST_REVISION {
            // Recompute coverage, scores and corrections under the new band definition.
            saved.scores = [Scores::default(); 3];
            saved.paired_scores = [Scores::default(); 3];
            saved.calibration = std::array::from_fn(|_| CalibrationWindow::default());
            baseline = Baseline::default();
        }
        ensure!(
            saved
                .calibration
                .iter()
                .chain([&baseline.calibration])
                .all(|window| {
                    window.misses.len() <= CALIBRATION_WINDOW
                        && window
                            .misses
                            .iter()
                            .flatten()
                            .all(|v| v.is_finite() && *v >= 0.)
                }),
            "checkpoint contains an invalid interval calibration window"
        );
        Ok(Self {
            history: saved.history,
            semantic_history,
            last_sample: saved.last_sample,
            completed: saved.completed,
            rejected: saved.rejected,
            discarded: saved.discarded,
            trial_coverage: saved.trial_coverage,
            scores: saved.scores,
            paired_scores: saved.paired_scores,
            calibration: saved.calibration,
            baseline,
            sampling: None,
        })
    }

    pub fn observations(&self) -> usize {
        self.history.len()
    }

    pub fn semantic_observations(&self) -> usize {
        self.semantic_history.len()
    }

    fn has_semantic_example(&self, key: u64) -> bool {
        self.semantic_history.iter().any(|o| {
            o.context
                .semantic
                .is_some_and(|profile| profile.dominant_event == key)
        })
    }

    fn store(&mut self, observation: Observation) {
        if let Some(profile) = observation.context.semantic {
            if !self.has_semantic_example(profile.dominant_event) {
                if self.semantic_history.len() == SEMANTIC_HISTORY_LIMIT {
                    self.semantic_history.pop_front();
                }
                self.semantic_history.push_back(observation.clone());
            }
        }
        if self.history.len() == HISTORY_LIMIT {
            self.history.pop_front();
        }
        self.history.push_back(observation);
    }

    pub fn pending(&self) -> usize {
        self.sampling.as_ref().map_or(0, |sample| {
            sample
                .trials
                .iter()
                .filter(|t| t.result().is_none())
                .count()
        })
    }

    pub fn discard_inflight(&mut self) {
        if let Some(sample) = self.sampling.take() {
            self.discarded += 1;
            self.rejected += sample.trials.len() as u64;
        }
    }

    pub fn evaluation(&self) -> [Evaluation; 3] {
        Mode::ALL.map(|mode| Evaluation {
            mode,
            vs_zero_drift: self.baseline.by_mode[mode.index()].summary(),
            all: self.scores[mode.index()].summary(),
            paired: self.paired_scores[mode.index()].summary(),
        })
    }

    pub fn baseline_evaluation(&self) -> BaselineEvaluation {
        BaselineEvaluation {
            all: self.baseline.all.summary(),
            paired: self.baseline.paired.summary(),
        }
    }

    fn forecast(&self, mode: Mode, cases: &[&Observation], c: &Config) -> Forecast {
        Forecast::from_paths(
            cases.iter().map(|case| case.path).collect(),
            c.horizon_secs,
            &self.calibration[mode.index()],
        )
    }

    fn baseline_prediction(&self, c: &Config) -> Option<Prediction> {
        if self.history.len() < c.min_samples as usize {
            return None;
        }
        // Match each observed path with its opposite to preserve a zero-drift reference.
        let paths = self
            .history
            .iter()
            .rev()
            .take((c.min_samples as usize).max(64))
            .flat_map(|case| [case.path, case.path.map(|r| -r)])
            .collect();
        Some(Forecast::from_paths(paths, c.horizon_secs, &self.baseline.calibration).prediction())
    }

    fn matching(
        &self,
        mode: Mode,
        context: Context,
        c: &Config,
        capacity: usize,
    ) -> Vec<&Observation> {
        let semantic = context.semantic.filter(|_| mode != Mode::Technical);
        let history = if semantic.is_some() {
            &self.semantic_history
        } else {
            &self.history
        };
        let mut ranked: Vec<_> = history
            .iter()
            .rev()
            .filter(|case| {
                semantic.is_none()
                    || semantic.map(|s| s.dominant_event)
                        != case.context.semantic.map(|s| s.dominant_event)
            })
            .filter_map(|case| {
                match_rank(mode, context, case.context, c.semantic_weight)
                    .filter(|(_, distance)| *distance <= MATCH_DISTANCE)
                    .map(|(tier, distance)| (tier, distance, case))
            })
            .collect();
        ranked.sort_by(|(at, ad, _), (bt, bd, _)| at.cmp(bt).then_with(|| ad.total_cmp(bd)));
        let min_samples = c.min_samples as usize;
        let tier_limit = ranked.get(min_samples - 1).map(|(tier, _, _)| *tier);
        ranked
            .into_iter()
            .take_while(|(tier, _, _)| tier_limit.is_none_or(|limit| *tier <= limit))
            .take(min_samples.max(capacity))
            .map(|(_, _, case)| case)
            .collect()
    }

    fn comparable(&self, mode: Mode, context: Context, c: &Config) -> Vec<&Observation> {
        self.matching(mode, context, c, FORECAST_NEIGHBORS)
    }

    pub fn maybe_sample(&mut self, context: Context, q: Quote, now: i64, c: &Config) {
        if self.sampling.is_some()
            || now - self.last_sample < c.sample_interval_secs * 1000
            || (context.market.is_none() && context.semantic.is_none())
        {
            return;
        }
        let mid = q.mid();
        if !mid.is_finite() || mid <= 0. {
            return;
        }
        let repeat_event = context
            .semantic
            .is_some_and(|profile| self.has_semantic_example(profile.dominant_event));
        let predictions = Mode::ALL.map(|mode| {
            if mode != Mode::Technical && repeat_event {
                return None;
            }
            let cases = self.comparable(mode, context, c);
            (cases.len() >= c.min_samples as usize)
                .then(|| self.forecast(mode, &cases, c).prediction())
        });
        let trials = candidate_plans(c)
            .map(|plan| Trials {
                normal: Trial::new(plan, now),
                stressed: Trial::new(plan, now),
            })
            .collect();
        let mut stress_config = c.clone();
        stress_config.fee_bps *= c.decision.cost_stress_factor;
        stress_config.slippage_bps *= c.decision.cost_stress_factor;
        stress_config.liquidation_fee_bps *= c.decision.cost_stress_factor;
        self.sampling = Some(Sampling {
            context,
            start_ms: now,
            mid,
            path: [0.; PATH_STEPS],
            step: 0,
            trials,
            stress_config,
            predictions,
            baseline: self.baseline_prediction(c),
        });
        self.last_sample = now;
    }

    pub fn advance(&mut self, q: Quote, now: i64, c: &Config) {
        let Some(sample) = self.sampling.as_mut() else {
            return;
        };
        let duration = c.horizon_secs * 1000;
        if sample.step < PATH_STEPS {
            let due = sample.start_ms + duration * (sample.step as i64 + 1) / PATH_STEPS as i64;
            let slack = c.stale_ms.min(duration / (PATH_STEPS as i64 * 2));
            if now > due + slack {
                self.discard_inflight();
                return;
            }
            if now >= due && q.book.recv >= due {
                let return_bps = (q.mid() / sample.mid - 1.) * 10_000.;
                if !return_bps.is_finite() {
                    self.discard_inflight();
                    return;
                }
                sample.path[sample.step] = return_bps;
                sample.step += 1;
            }
        }
        for trial in &mut sample.trials {
            trial.normal.advance(q, now, c);
            trial.stressed.advance(q, now, &sample.stress_config);
        }
        if sample.step < PATH_STEPS
            || (now <= sample.start_ms + duration + 2 * c.latency_ms + 2 * c.stale_ms
                && sample.trials.iter().any(|trial| trial.result().is_none()))
        {
            return;
        }
        let sample = self.sampling.take().expect("active sample");
        let paired = sample.predictions.iter().all(Option::is_some);
        let adjusted_paired = sample
            .predictions
            .iter()
            .chain([&sample.baseline])
            .all(|prediction| prediction.is_some_and(|p| p.adjusted.is_some()));
        let outcome = sample.path[PATH_STEPS - 1];
        let reference_brier = sample.baseline.map(|reference| reference.brier(outcome));
        for (i, prediction) in sample.predictions.into_iter().enumerate() {
            if let Some(prediction) = prediction {
                let model_brier = self.scores[i].record(prediction, sample.path, true);
                if let Some(reference) = reference_brier {
                    self.baseline.by_mode[i].record(model_brier, reference);
                }
                if paired {
                    self.paired_scores[i].record(prediction, sample.path, adjusted_paired);
                }
                self.calibration[i].update(prediction, sample.path);
            }
        }
        if let Some(prediction) = sample.baseline {
            self.baseline.all.record(prediction, sample.path, true);
            if paired {
                self.baseline
                    .paired
                    .record(prediction, sample.path, adjusted_paired);
            }
            self.baseline.calibration.update(prediction, sample.path);
        }
        let scenarios: Vec<_> = sample.trials.iter().map(Trials::result).collect();
        self.trial_coverage.record(&scenarios);
        self.rejected += scenarios
            .iter()
            .filter(|s| s.is_none_or(|s| !s.normal.filled))
            .count() as u64;
        self.completed += 1;
        self.store(Observation {
            context: sample.context,
            path: sample.path,
            started_ms: Some(sample.start_ms),
            scenarios: Some(scenarios),
        });
    }

    pub fn assess(
        &self,
        mode: Mode,
        context: Context,
        q: Quote,
        equity: f64,
        c: &Config,
    ) -> Assessment {
        let decision_capacity =
            DECISION_NEIGHBORS.max(c.decision.min_effective_blocks.ceil() as usize);
        let all_cases = self.matching(mode, context, c, decision_capacity);
        let forecast_count = all_cases
            .len()
            .min((c.min_samples as usize).max(FORECAST_NEIGHBORS));
        let cases = &all_cases[..forecast_count];
        let mut result = Assessment {
            mode,
            forecast: None,
            matches: MatchSummary::new(mode, context, cases),
            decision: "No Trade",
            reason: "insufficient comparable paths",
            choice: None,
            effective_blocks: None,
            execution_cases: 0,
        };
        if cases.len() < c.min_samples as usize {
            if match_rank(mode, context, context, c.semantic_weight).is_none() {
                result.reason = "waiting for input for this model";
            } else if mode != Mode::Technical && context.semantic.is_some() {
                result.reason = "insufficient distinct comparable events";
            }
            return result;
        }
        result.forecast = Some(self.forecast(mode, cases, c));
        let spread = q.spread_bps();
        if !spread.is_finite()
            || !(0. ..=c.max_spread_bps).contains(&spread)
            || !equity.is_finite()
            || equity <= 0.
        {
            result.reason = "market or portfolio risk limit";
            return result;
        }
        let block_width = c
            .sample_interval_secs
            .saturating_mul(i64::from(c.decision.block_windows))
            .saturating_mul(1000);
        let mut eligible: Vec<_> = all_cases
            .iter()
            .filter_map(|&case| {
                Some((
                    case.started_ms?.div_euclid(block_width),
                    case.scenarios.as_ref().map(|_| case)?,
                ))
            })
            .collect();
        eligible.sort_unstable_by_key(|(time_block, _)| *time_block);
        let mut sizes = Vec::new();
        let mut previous = None;
        let observations: Vec<_> = eligible
            .into_iter()
            .map(|(time_block, case)| {
                if previous != Some(time_block) {
                    sizes.push(0);
                    previous = Some(time_block);
                }
                let index = sizes.len() - 1;
                sizes[index] += 1;
                (index, case)
            })
            .collect();
        let effective = decision::effective_blocks(&sizes);
        result.effective_blocks = Some(effective);
        result.execution_cases = observations.len();
        if effective < c.decision.min_effective_blocks
            || observations.len() < c.min_samples as usize
        {
            result.reason = "insufficient time-block execution evidence";
            return result;
        }

        let plans: Vec<_> = candidate_plans(c).collect();
        if plans.is_empty() {
            result.reason = "no admissible leverage and stop combination";
            return result;
        }
        let arm_alpha = c.decision.family_alpha / (2 * Mode::ALL.len()) as f64;
        let liquidation_alpha = arm_alpha / plans.len() as f64;
        let mut liquidation_checks = std::collections::BTreeMap::new();
        let mut liquidation_allowed = |hits, blocks| {
            *liquidation_checks.entry((hits, blocks)).or_insert_with(|| {
                decision::liquidation_allowed(
                    hits,
                    blocks,
                    c.decision.max_liquidation_probability,
                    liquidation_alpha,
                )
            })
        };
        if !liquidation_allowed(0, sizes.len()) {
            result.reason = "insufficient time blocks to bound liquidation risk";
            return result;
        }
        let evidence = ExecutionEvidence {
            observations: &observations,
            sizes: &sizes,
            min_effective_blocks: c.decision.min_effective_blocks,
            equity,
            min_fills: c.min_samples,
        };
        let Some(mut bootstrap) = Bootstrap::new(&sizes, arm_alpha) else {
            result.reason = "insufficient bootstrap draws for the growth bound";
            return result;
        };
        let candidates: Vec<_> = plans
            .into_iter()
            .enumerate()
            .filter(|(_, plan)| admissible_size(*plan, equity, q, c, spread))
            .filter_map(|(i, plan)| evidence.score(i, plan, &mut bootstrap))
            .collect();
        if candidates.is_empty() {
            result.reason = "no tested size with sufficient execution evidence and capacity";
            return result;
        }

        let critical = bootstrap.critical(c.confidence_z);
        result.reason = "tail-loss or liquidation limit";
        let mut liquidation_blocked_edge = false;
        for candidate in candidates {
            let ScoredPlan {
                plan,
                stats,
                growth,
                effective_blocks,
                cvar99,
                worst_loss,
                hit_blocks,
                exposed_blocks,
            } = candidate;
            if cvar99 > c.decision.max_cvar_fraction
                || worst_loss > c.decision.max_scenario_loss_fraction
                || !liquidation_allowed(0, exposed_blocks)
            {
                continue;
            }
            result.reason = "no positive corrected log-growth edge under stressed costs";
            let score = growth.lower(critical);
            let lower_bps = score.exp_m1() * equity / plan.notional * 10_000.;
            if lower_bps <= c.min_edge_bps {
                continue;
            }
            if result.choice.is_none_or(|old| score > old.score) {
                if !liquidation_allowed(hit_blocks, exposed_blocks) {
                    liquidation_blocked_edge = true;
                    continue;
                }
                result.choice = Some(Choice {
                    plan,
                    stats,
                    lower_bps,
                    score,
                    risk: Some(Limits {
                        effective_blocks,
                        cvar99,
                        worst_loss,
                        liquidation_upper: decision::liquidation_upper(
                            hit_blocks,
                            exposed_blocks,
                            liquidation_alpha,
                        ),
                    }),
                });
            }
        }
        if let Some(choice) = result.choice {
            result.decision = if choice.plan.side == Side::Long {
                "Long"
            } else {
                "Short"
            };
            result.reason = "positive corrected log-growth edge";
        } else if liquidation_blocked_edge {
            result.reason = "tail-loss or liquidation limit";
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{Book, Mark};

    #[test]
    fn paper_trial_counts_distinguish_cost_scenarios_incomplete_and_rejected_entries() {
        let rejected = CandidateOutcome::default();
        let fill = CandidateOutcome {
            filled: true,
            ..rejected
        };
        let liquidation = CandidateOutcome {
            liquidated: true,
            ..fill
        };
        let mut totals = TrialCoverage::default();
        totals.record(&[
            Some(Scenario {
                normal: fill,
                stressed: liquidation,
            }),
            None,
            Some(Scenario {
                normal: rejected,
                stressed: rejected,
            }),
        ]);
        totals.record(&[Some(Scenario {
            normal: fill,
            stressed: rejected,
        })]);
        assert_eq!(
            (
                totals.windows,
                totals.complete_pairs,
                totals.incomplete_pairs
            ),
            (2, 3, 1)
        );
        assert_eq!((totals.normal_fills, totals.stressed_fills), (2, 1));
        assert_eq!(
            (totals.normal_liquidations, totals.stressed_liquidations),
            (0, 1)
        );
    }

    #[test]
    fn forecasts_match_exact_lean_examples() -> Result<()> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ForecastCase {
            values: Vec<f64>,
            bounds: [f64; 2],
            direction_counts: [f64; 3],
            brier_numerators: [f64; 3],
            calibration_size: usize,
            correction: f64,
        }

        let cases: Vec<ForecastCase> =
            serde_json::from_str(include_str!("../formal/forecast-cases.json"))?;
        assert!(!cases.is_empty());
        for case in cases {
            // Integer misses 1..=n in reverse order expose the selected one-based rank.
            let window = CalibrationWindow {
                misses: (1..=case.calibration_size)
                    .rev()
                    .map(|miss| [miss as f64; PATH_STEPS])
                    .collect(),
            };
            let paths = case.values.into_iter().map(|x| [x; PATH_STEPS]).collect();
            let f = Forecast::from_paths(paths, 60, &window);
            let n = f.samples as f64;
            let band = f.quantiles[PATH_STEPS - 1];
            assert_eq!([band.lower_bps, band.upper_bps], case.bounds);
            let adjusted = f.adjusted_quantiles80.unwrap()[PATH_STEPS - 1];
            let tolerance = 4. * f64::EPSILON * case.correction;
            let lower = band.lower_bps - case.correction;
            let upper = band.upper_bps + case.correction;
            assert!((lower - tolerance..=lower).contains(&adjusted.lower_bps));
            assert!((upper..=upper + tolerance).contains(&adjusted.upper_bps));
            let prediction = f.prediction();
            assert_eq!(
                prediction.probabilities,
                case.direction_counts.map(|k| k / n)
            );
            for (endpoint, numerator) in [-1., 0., 1.].into_iter().zip(case.brier_numerators) {
                let mut scores = Scores::default();
                scores.record(prediction, [endpoint; PATH_STEPS], false);
                let expected = numerator / (n * n);
                assert!((scores.summary().brier.unwrap() - expected).abs() <= 1e-14);
            }
        }
        Ok(())
    }

    #[test]
    fn empirical_bands_bound_both_tails_and_reflect_with_the_paths() {
        let paths = (0..12)
            .rev()
            .map(|i| {
                let x = f64::from(i);
                [x, -x, x.clamp(1., 10.), 5.]
            })
            .collect();
        let forecast = Forecast::from_paths(paths, 60, &CalibrationWindow::default());
        let bands = forecast
            .quantiles
            .map(|q| [q.lower_bps, q.median_bps, q.upper_bps]);
        assert_eq!(
            bands,
            [[1., 5.5, 10.], [-10., -5.5, -1.], [1., 5.5, 10.], [5.; 3]]
        );
        for (i, [lower, _, upper]) in bands.iter().enumerate() {
            let lower_tail = forecast.paths_bps.iter().filter(|p| p[i] < *lower).count();
            let upper_tail = forecast.paths_bps.iter().filter(|p| p[i] > *upper).count();
            assert!(10 * lower_tail <= forecast.samples && 10 * upper_tail <= forecast.samples);
        }
        let single = empirical_band80(&[7.]);
        assert_eq!(
            [single.lower_bps, single.median_bps, single.upper_bps],
            [7.; 3]
        );
        assert_eq!(empirical_band80(&[-f64::MAX, f64::MAX]).median_bps, 0.);
    }

    #[test]
    fn interval_calibration_uses_prior_misses_at_each_horizon() -> Result<()> {
        let mut window = CalibrationWindow::default();
        let raw = [Quantile {
            lower_bps: 10.,
            median_bps: 11.,
            upper_bps: 12.,
        }; PATH_STEPS];
        let forecast = Prediction {
            probabilities: [0., 0., 1.],
            raw,
            adjusted: None,
        };
        let actual = [5., 8., 7., 9.];
        for _ in 1..MIN_CALIBRATION_ERRORS {
            window.update(forecast, actual);
        }
        assert!(window.adjust(raw).is_none());
        window.update(forecast, [-100.; PATH_STEPS]);
        let encoded = serde_json::to_string(&window)?;
        let mut restored: CalibrationWindow = serde_json::from_str(&encoded)?;
        let adjusted = restored.adjust(raw).unwrap();
        for ((band, lower), upper) in adjusted.iter().zip(actual).zip([17., 14., 15., 13.]) {
            assert!(band.lower_bps <= lower && lower - band.lower_bps < 1e-14);
            assert!(band.upper_bps >= upper && band.upper_bps - upper < 1e-14);
        }
        let mut stats = Scores::default();
        stats.record(
            Prediction {
                adjusted: Some(adjusted),
                ..forecast
            },
            actual,
            true,
        );
        let summary = stats.summary().interval_comparison.unwrap();
        assert_eq!(
            (summary.raw_coverage80, summary.adjusted_coverage80),
            (0., 1.)
        );
        assert_eq!(summary.raw_interval_score_bps, 12.);
        assert!((summary.adjusted_interval_score_bps - 4.).abs() < 1e-14);
        for _ in 0..CALIBRATION_WINDOW {
            restored.update(forecast, [11.; PATH_STEPS]);
        }
        assert_eq!(restored.misses.len(), CALIBRATION_WINDOW);
        assert_eq!(restored.adjust(raw).unwrap()[0].lower_bps, 10.);
        Ok(())
    }

    #[test]
    fn calibrated_bands_include_rounded_boundary_misses_and_extreme_distances() -> Result<()> {
        let raw = [1e6, -1e6, f64::MAX, f64::MIN].map(|x| Quantile {
            lower_bps: x,
            median_bps: x,
            upper_bps: x,
        });
        let near_zero = (1_f64.next_down() - 1.) * 10_000.;
        let actual = [near_zero, -near_zero, f64::MIN, f64::MAX];
        let forecast = Prediction {
            raw,
            probabilities: [0., 1., 0.],
            adjusted: None,
        };
        let mut window = CalibrationWindow::default();
        for _ in 0..MIN_CALIBRATION_ERRORS {
            window.update(forecast, actual);
        }
        assert_eq!(window.misses[0], [1e6, 1e6, f64::MAX, f64::MAX]);
        let restored: CalibrationWindow = serde_json::from_slice(&serde_json::to_vec(&window)?)?;
        let adjusted = restored.adjust(raw).unwrap();
        for (band, x) in adjusted.iter().zip(actual) {
            assert!(band.lower_bps <= x && x <= band.upper_bps);
            assert!(band.lower_bps.is_finite() && band.upper_bps.is_finite());
        }
        Ok(())
    }

    #[test]
    fn checkpoint_rejects_invalid_retained_calibration_misses() -> Result<()> {
        let cfg = Config::parse(include_str!("../config.toml"))?;
        for invalid in [-1., f64::NAN, f64::INFINITY] {
            let mut model = Model::default();
            model.calibration[1].misses.push_back([invalid; PATH_STEPS]);
            assert!(Model::resume(model.into_checkpoint(), &cfg).is_err());
            let mut model = Model::default();
            model
                .baseline
                .calibration
                .misses
                .push_back([invalid; PATH_STEPS]);
            assert!(Model::resume(model.into_checkpoint(), &cfg).is_err());
        }
        Ok(())
    }

    #[test]
    fn checkpoint_resumes_only_scores_and_corrections_from_the_current_forecast() -> Result<()> {
        let cfg = Config::parse(include_str!("../config.toml"))?;
        let scores = [Scores {
            n: 7,
            ..Scores::default()
        }; 3];
        let window = CalibrationWindow {
            misses: VecDeque::from([[2.; PATH_STEPS]]),
        };
        let mut model = Model {
            scores,
            paired_scores: scores,
            calibration: std::array::from_fn(|_| window.clone()),
            baseline: Baseline {
                by_mode: [MatchedBrier::default(); 3],
                all: scores[0],
                paired: scores[0],
                calibration: window,
            },
            ..Model::default()
        };
        model.store(Observation {
            context: context(0., 0.8, 41),
            path: [1.; PATH_STEPS],
            started_ms: None,
            scenarios: None,
        });
        let checkpoint = serde_json::to_value(model.into_checkpoint())?;
        assert_eq!(checkpoint["matching_revision"], FORECAST_REVISION);
        for revision in [None, Some(1), Some(FORECAST_REVISION)] {
            let mut payload = checkpoint.clone();
            if let Some(revision) = revision {
                payload["matching_revision"] = revision.into();
            } else {
                payload.as_object_mut().unwrap().remove("matching_revision");
            }
            let restored = Model::resume(serde_json::from_value(payload)?, &cfg)?;
            assert_eq!(restored.observations(), 1);
            assert_eq!(restored.semantic_observations(), 1);
            let current = revision == Some(FORECAST_REVISION);
            let expected = if current { 7 } else { 0 };
            for evaluation in restored.evaluation() {
                assert_eq!(
                    (evaluation.all.count, evaluation.paired.count),
                    (expected, expected)
                );
            }
            let baseline = restored.baseline_evaluation();
            assert_eq!(
                (baseline.all.count, baseline.paired.count),
                (expected, expected)
            );
            assert!(restored
                .calibration
                .iter()
                .chain([&restored.baseline.calibration])
                .all(|window| window.misses.len() == usize::from(current)));
        }
        Ok(())
    }

    fn quote(price: f64, time: i64) -> Quote {
        Quote {
            book: Book {
                bid: price - 0.005,
                ask: price + 0.005,
                bid_qty: 1000.,
                ask_qty: 1000.,
                ts: time,
                recv: time,
            },
            mark: Mark {
                price,
                rate: 0.,
                next: 0,
                ts: time,
                recv: time,
            },
        }
    }

    fn context(market: f64, effect: f64, event: u64) -> Context {
        let mut scopes =
            [[None; crate::economics::ECONOMIC_CHANNELS]; crate::analysis::ECONOMIC_SCOPES];
        scopes[0][0] = Some(effect);
        Context {
            market: Some([Some(market); 6]),
            semantic: Some(SemanticContext {
                scopes,
                dominant_event: event,
                dominant_kind: None,
            }),
            market_regime: None,
        }
    }

    #[test]
    fn ablation_variants_select_cases_from_only_their_own_inputs() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.min_samples = 2;
        c.decision.min_effective_blocks = 2.;
        c.decision.max_liquidation_probability = 1.;
        let mut model = Model::default();
        for (i, (case, bps, winner)) in [
            (context(1., -1., 1), 8., Side::Long),
            (context(1., -1., 2), 10., Side::Long),
            (context(-1., 1., 3), -8., Side::Short),
            (context(-1., 1., 4), -10., Side::Short),
        ]
        .into_iter()
        .enumerate()
        {
            model.store(Observation {
                context: case,
                path: [bps / 4., bps / 2., bps * 0.75, bps],
                started_ms: Some(i as i64 * 130_000),
                scenarios: Some(
                    candidate_plans(&c)
                        .map(|p| {
                            let outcome = CandidateOutcome {
                                bps: if p.side == winner { 12. } else { -12. },
                                liquidated: false,
                                filled: true,
                            };
                            Some(Scenario {
                                normal: outcome,
                                stressed: outcome,
                            })
                        })
                        .collect(),
                ),
            });
        }
        let query = context(1., 1., 5);
        let quote = quote(100., 1_000_000);
        let tech = model.assess(Mode::Technical, query, quote, 1000., &c);
        let semantic = model.assess(Mode::Semantic, query, quote, 1000., &c);
        let combined = model.assess(Mode::Combined, query, quote, 1000., &c);
        assert_eq!(tech.forecast.unwrap().p_up, 1.);
        assert_eq!(semantic.forecast.unwrap().p_down, 1.);
        assert_eq!(tech.choice.unwrap().plan.side, Side::Long);
        assert_eq!(semantic.choice.unwrap().plan.side, Side::Short);
        assert_eq!(combined.decision, "No Trade");
        assert!(combined.forecast.is_none());
        let fallback = model.assess(
            Mode::Combined,
            Context {
                market: query.market,
                semantic: None,
                market_regime: None,
            },
            quote,
            1000.,
            &c,
        );
        assert_eq!(fallback.forecast.unwrap().p_up, 1.);
        assert_eq!(fallback.choice.unwrap().plan.side, Side::Long);
        Ok(())
    }

    #[test]
    #[ignore = "release-mode benchmark, prints elapsed time"]
    fn benchmark_warm_assessment() -> Result<()> {
        use std::{hash::Hasher, hint::black_box, time::Instant};

        let c = Config::parse(include_str!("../config.toml"))?;
        let query = context(0.1, 0.1, 123);
        let plans: Vec<_> = candidate_plans(&c).collect();
        let mut model = Model::default();
        for i in 0..DECISION_NEIGHBORS {
            let scenarios = (0..plans.len())
                .map(|j| {
                    let normal = CandidateOutcome {
                        bps: ((17 * i + 31 * j) % 97) as f64 - 28.,
                        filled: true,
                        liquidated: false,
                    };
                    let stressed = CandidateOutcome {
                        bps: normal.bps - 8.,
                        ..normal
                    };
                    Some(Scenario { normal, stressed })
                })
                .collect();
            model.store(Observation {
                context: query,
                path: [((17 * i) % 97) as f64 - 48.; PATH_STEPS],
                started_ms: Some(i as i64 * c.sample_interval_secs * 1000),
                scenarios: Some(scenarios),
            });
        }
        let assess = || model.assess(Mode::Technical, query, quote(100., 12_000_000), 1000., &c);
        let first = assess();
        assert!(first.choice.is_some());
        assert_eq!(first.execution_cases, DECISION_NEIGHBORS);
        let mut digest = std::hash::DefaultHasher::new();
        digest.write(&serde_json::to_vec(&first)?);
        for _ in 0..3 {
            black_box(assess());
        }
        let mut batches = [std::time::Duration::ZERO; 7];
        for batch in &mut batches {
            let start = Instant::now();
            for _ in 0..8 {
                black_box(assess());
            }
            *batch = start.elapsed() / 8;
        }
        batches.sort_unstable();
        println!(
            "{} scenarios × {} plans, median {:?} per assessment, digest {:016x}",
            first.execution_cases,
            plans.len(),
            batches[3],
            digest.finish()
        );
        Ok(())
    }

    #[test]
    fn a_positive_edge_obeys_the_exact_dyadic_liquidation_boundary() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.min_samples = 12;
        c.decision.leverage_mode = LeverageMode::Fixed;
        c.decision.notional_grid = vec![100., 250.];
        c.stop_bps = vec![10.];
        c.take_bps = vec![20.];
        c.decision.max_liquidation_probability = 0.5;
        // Four plans, two risk families and three modes. At cap 1/2,
        // P(H ≤ 1) = (1 + 15)/2^15 = 1/2048 for fifteen exposed blocks.
        assert_eq!(candidate_plans(&c).count(), 4);
        c.decision.family_alpha = 24. / 2048.;
        let query = context(0.1, 0.1, 123);
        let mut model = Model::default();
        for i in 0..15 {
            let scenarios = candidate_plans(&c)
                .map(|plan| {
                    let hit = i == 0 && plan.notional == 250.;
                    let outcome = CandidateOutcome {
                        bps: if hit || plan.side == Side::Short {
                            -200.
                        } else {
                            2000.
                        },
                        filled: true,
                        liquidated: hit,
                    };
                    Some(Scenario {
                        normal: outcome,
                        stressed: outcome,
                    })
                })
                .collect();
            model.store(Observation {
                context: query,
                path: [2.; PATH_STEPS],
                started_ms: Some(i * 130_000),
                scenarios: Some(scenarios),
            });
        }
        let choose = |c: &Config| {
            model
                .assess(Mode::Technical, query, quote(100., 10_000_000), 1000., c)
                .choice
                .unwrap()
                .plan
        };
        assert_eq!(choose(&c).notional, 250.);
        c.decision.family_alpha = c.decision.family_alpha.next_down();
        assert_eq!(choose(&c).notional, 100.);
        Ok(())
    }

    #[test]
    fn stressed_tail_limits_choose_the_other_tested_size_without_resizing() -> Result<()> {
        let mut config = Config::parse(include_str!("../config.toml"))?;
        config.min_samples = 10;
        config.risk_fraction = 0.05;
        config.decision.leverage_mode = LeverageMode::Fixed;
        config.decision.fixed_leverage = 10.;
        config.decision.notional_grid = vec![100., 250.];
        config.decision.min_effective_blocks = 10.;
        config.decision.max_liquidation_probability = 0.8;
        config.decision.max_cvar_fraction = 0.003;
        config.stop_bps = vec![10.];
        config.take_bps = vec![20.];
        let query = context(0.1, 0.1, 123);
        let mut model = Model::default();
        for index in 0..40 {
            let scenarios = candidate_plans(&config)
                .map(|plan| {
                    let normal = CandidateOutcome {
                        bps: if plan.side == Side::Long { 120. } else { -25. },
                        liquidated: false,
                        filled: true,
                    };
                    let stressed = CandidateOutcome {
                        bps: if plan.side == Side::Short {
                            -25.
                        } else if plan.notional == 250. && index == 0 {
                            -200.
                        } else {
                            100.
                        },
                        ..normal
                    };
                    Some(Scenario { normal, stressed })
                })
                .collect();
            model.store(Observation {
                context: query,
                path: [2.; PATH_STEPS],
                started_ms: Some(index * 130_000),
                scenarios: Some(scenarios),
            });
        }
        let current = quote(100., 10_000_000);
        let safe = model
            .assess(Mode::Technical, query, current, 1000., &config)
            .choice
            .unwrap();
        assert_eq!(safe.plan.notional, 100.);
        assert_eq!(safe.plan.leverage, 10.);

        config.decision.max_cvar_fraction = 0.01;
        let relaxed = model
            .assess(Mode::Technical, query, current, 1000., &config)
            .choice
            .unwrap();
        assert_eq!(relaxed.plan.notional, 250.);
        assert!((relaxed.risk.unwrap().cvar99 - 0.005).abs() < 1e-12);

        config.decision.max_liquidation_probability = 0.01;
        let halted = model.assess(Mode::Technical, query, current, 1000., &config);
        assert!(halted.choice.is_none());
        assert_eq!(
            halted.reason,
            "insufficient time blocks to bound liquidation risk"
        );

        config.decision.max_liquidation_probability = 0.3;
        for observation in model.history.iter_mut().skip(10) {
            for scenario in observation.scenarios.as_mut().unwrap().iter_mut().flatten() {
                scenario.normal = CandidateOutcome::default();
                scenario.stressed = CandidateOutcome::default();
            }
        }
        let sparse_fills = model.assess(Mode::Technical, query, current, 1000., &config);
        assert_eq!(sparse_fills.execution_cases, 40);
        assert!(sparse_fills.choice.is_none());
        assert_eq!(sparse_fills.reason, "tail-loss or liquidation limit");
        Ok(())
    }

    #[test]
    fn scores_only_forecasts_made_before_the_shared_observation() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.min_samples = 2;
        c.horizon_secs = 8;
        c.sample_interval_secs = 10;
        c.latency_ms = 0;
        let mut model = Model::default();
        for sample in 0..3 {
            let start = 1_000_000 + 10_000 * sample;
            model.maybe_sample(
                context(0.5, 0.8, sample as u64 + 1),
                quote(100., start),
                start,
                &c,
            );
            assert_eq!(model.completed, sample as u64);
            for step in 1..=4 {
                let ts = start + step * 2000;
                model.advance(quote(100. + step as f64 * 0.1, ts), ts, &c);
            }
            // These sparse fixtures enter on the first update, two seconds after the origin.
            model.advance(quote(100.4, start + 10_000), start + 10_000, &c);
            assert_eq!(model.completed, sample as u64 + 1);
        }
        let evaluation = model.evaluation();
        assert!(evaluation
            .iter()
            .all(|result| result.paired.count == 1 && result.paired.brier == Some(0.)));
        let snapshot = serde_json::to_string(&model.into_checkpoint())?;
        let restored = Model::resume(serde_json::from_str(&snapshot)?, &c)?;
        assert_eq!(restored.observations(), 3);
        assert_eq!(restored.evaluation()[0].paired.count, 1);
        Ok(())
    }

    #[test]
    fn zero_drift_comparison_uses_each_modes_own_completed_windows() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.min_samples = 2;
        c.horizon_secs = 8;
        c.sample_interval_secs = 10;
        c.latency_ms = 0;
        let mut model = Model::default();
        let mut technical = context(0.5, 0.8, 1);
        technical.semantic = None;
        for i in 0..4 {
            let start = 1_000_000 + i * 10_000;
            model.maybe_sample(technical, quote(100., start), start, &c);
            if i == 3 {
                model.discard_inflight();
                break;
            }
            for step in 1..=5 {
                let t = start + step * 2000;
                model.advance(quote(100. + step as f64 * 0.1, t), t, &c);
            }
        }
        let saved = serde_json::to_value(model.into_checkpoint())?;
        let restored = Model::resume(serde_json::from_value(saved.clone())?, &c)?;
        assert_eq!(restored.trial_coverage.windows, 3);
        assert_eq!(
            restored.trial_coverage.complete_pairs + restored.trial_coverage.incomplete_pairs,
            3 * candidate_plans(&c).count() as u64
        );
        let evaluation = restored.evaluation();
        assert_eq!(evaluation[0].paired.count, 0);
        for i in [0, 2] {
            let comparison = evaluation[i].vs_zero_drift.unwrap();
            assert_eq!(comparison.count, 1);
            assert_eq!(comparison.model_brier, 0.);
            assert_eq!(comparison.reference_brier, 0.5);
            assert_eq!(comparison.brier_skill, Some(1.));
        }
        assert!(evaluation[1].vs_zero_drift.is_none());
        let warm = restored.warm_start();
        assert_eq!(warm.trial_coverage.windows, 0);
        assert!(warm.evaluation()[0].vs_zero_drift.is_none());

        // Older checkpoints have evaluated windows but no matched reference sums.
        let mut older = saved;
        older.as_object_mut().unwrap().remove("trial_coverage");
        older["baseline"].as_object_mut().unwrap().remove("by_mode");
        let prior = Model::resume(serde_json::from_value(older)?, &c)?.evaluation();
        assert_eq!(prior[0].all.count, 1);
        assert!(prior[0].vs_zero_drift.is_none());
        let mut perfect_reference = MatchedBrier::default();
        perfect_reference.record(0.25, 0.);
        assert!(perfect_reference.summary().unwrap().brier_skill.is_none());
        Ok(())
    }

    #[test]
    fn large_finite_midprices_preserve_the_observed_path_return() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.horizon_secs = 8;
        let start = 1_000_000;
        let mut model = Model::default();
        model.maybe_sample(context(0., 0.7, 42), quote(1e308, start), start, &c);
        model.advance(quote(5e307, start + 2000), start + 2000, &c);
        assert_eq!(model.sampling.as_ref().unwrap().path[0], -5000.);
        Ok(())
    }

    #[test]
    fn nonfinite_path_return_discards_the_sample() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.horizon_secs = 8;
        let start = 1_000_000;
        let mut model = Model::default();
        model.maybe_sample(context(0., 0.7, 42), quote(100., start), start, &c);
        model.advance(quote(1e307, start + 2000), start + 2000, &c);
        assert_eq!(model.discarded, 1);
        assert_eq!(model.completed, 0);
        assert_eq!(model.observations(), 0);
        assert_eq!(model.pending(), 0);
        Ok(())
    }

    #[test]
    fn missing_path_landmarks_never_create_calibration_data() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.horizon_secs = 8;
        let mut model = Model::default();
        let start = 1_000_000;
        model.maybe_sample(context(0., 0.7, 42), quote(100., start), start, &c);
        model.advance(quote(101., start + 4000), start + 4000, &c);
        assert_eq!(model.discarded, 1);
        assert_eq!(model.observations(), 0);
        assert_eq!(model.pending(), 0);
        Ok(())
    }

    #[test]
    fn repeated_event_counts_once_and_current_event_is_held_out() -> Result<()> {
        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.min_samples = 2;
        let mut model = Model::default();
        let example = |context, ret| Observation {
            context,
            path: [ret; PATH_STEPS],
            started_ms: None,
            scenarios: None,
        };
        let earlier = context(0., 0.8, 41);
        let current = context(0., 0.8, 42);
        model.store(example(earlier, 10.));
        model.store(example(current, 20.));
        for _ in 0..HISTORY_LIMIT {
            model.store(example(current, 30.));
        }
        assert_eq!(model.semantic_observations(), 2);
        assert_eq!(model.observations(), HISTORY_LIMIT);
        for mode in [Mode::Semantic, Mode::Combined] {
            let neighbors = model.comparable(mode, current, &c);
            assert_eq!(neighbors.len(), 1);
            assert_eq!(neighbors[0].path[0], 10.);
        }
        let restored = Model::resume(
            serde_json::from_str(&serde_json::to_string(&model.into_checkpoint())?)?,
            &c,
        )?;
        assert_eq!(restored.semantic_observations(), 2);
        assert_eq!(
            restored.comparable(Mode::Semantic, current, &c)[0].path[0],
            10.
        );
        Ok(())
    }

    #[test]
    fn lookup_prefers_known_matching_context_and_uses_missing_labels_only_when_needed() -> Result<()>
    {
        use crate::analysis::{MarketRegime, TrendRegime, VolatilityRegime};

        let mut c = Config::parse(include_str!("../config.toml"))?;
        c.min_samples = 2;
        let rising = MarketRegime {
            trend: TrendRegime::Rising,
            volatility: VolatilityRegime::Normal,
        };
        let falling = MarketRegime {
            trend: TrendRegime::Falling,
            volatility: VolatilityRegime::Normal,
        };
        let tagged = |event, signal, kind, regime| {
            let mut view = context(signal, signal, event);
            view.semantic.as_mut().unwrap().dominant_kind = kind;
            view.market_regime = regime;
            view
        };
        let matching = Some(EventKind::Regulation);
        let mut model = Model::default();
        for (view, ret) in [
            (tagged(1, 0.5, matching, Some(rising)), 10.),
            (tagged(2, 0.6, matching, Some(rising)), 20.),
            (
                tagged(3, 0., Some(EventKind::MacroRelease), Some(falling)),
                -10.,
            ),
            (tagged(4, 0., None, None), 0.),
        ] {
            model.store(Observation {
                context: view,
                path: [ret; PATH_STEPS],
                started_ms: None,
                scenarios: None,
            });
        }
        let query = tagged(5, 0., matching, Some(rising));
        for mode in Mode::ALL {
            let cases = model.comparable(mode, query, &c);
            assert_eq!(
                cases.iter().map(|case| case.path[0]).collect::<Vec<_>>(),
                [10., 20.]
            );
        }
        c.min_samples = 3;
        let cases = model.comparable(Mode::Combined, query, &c);
        assert_eq!(
            cases.iter().map(|case| case.path[0]).collect::<Vec<_>>(),
            [10., 20., 0.]
        );
        let counts = MatchSummary::new(Mode::Combined, query, &cases);
        assert_eq!(
            (counts.same_regime, counts.same_event_kind),
            (Some(2), Some(2))
        );
        Ok(())
    }

    #[test]
    fn fusion_weight_changes_order_within_the_same_tier() {
        let query = context(0., 0., 1);
        let better_market = context(0.05, 0.8, 2);
        let better_economics = context(0.8, 0.05, 3);
        let rank = |candidate, weight| {
            match_rank(Mode::Combined, query, candidate, weight)
                .unwrap()
                .1
        };
        assert!(rank(better_market, 0.2) < rank(better_economics, 0.2));
        assert!(rank(better_market, 0.8) > rank(better_economics, 0.8));
    }
}
