//! Decision evidence from completed, chronologically grouped paper scenarios.
use serde::{Deserialize, Serialize};

const STANDARD_RANKS: usize = 512;
const BOOTSTRAP_SEED: u64 = 0x3c54_da91_73e5_4b81_u64;

#[derive(Clone, Copy, Debug, Default)]
pub struct Block {
    pub observations: usize,
    pub growth_sum: f64,
    pub liquidated: bool,
    pub executed: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Limits {
    pub effective_blocks: f64,
    pub cvar99: f64,
    pub worst_loss: f64,
    pub liquidation_upper: f64,
}

pub fn effective_blocks(sizes: &[usize]) -> f64 {
    let count = sizes.iter().sum::<usize>() as f64;
    let squares = sizes.iter().map(|&size| (size as f64).powi(2)).sum::<f64>();
    if squares > 0. {
        count * count / squares
    } else {
        0.
    }
}

// Invert the binomial lower tail for independent blocks sharing one hit probability.
// The logarithms and bisection approximate the exact endpoint in formal/Liquidation.lean.
pub fn liquidation_upper(hits: usize, blocks: usize, alpha: f64) -> f64 {
    if blocks == 0 || hits >= blocks {
        return 1.;
    }
    if hits == 0 {
        return -(alpha.ln() / blocks as f64).exp_m1();
    }
    let log_choose: Vec<f64> = (1..=hits)
        .scan(0., |sum, k| {
            *sum += ((blocks - k + 1) as f64 / k as f64).ln();
            Some(*sum)
        })
        .collect();
    let mut lower = hits as f64 / blocks as f64;
    let mut upper = 1.;
    for _ in 0..40 {
        let p = (lower + upper) * 0.5;
        let log_p = p.ln();
        let log_q = (-p).ln_1p();
        let cdf = (blocks as f64 * log_q).exp()
            + log_choose
                .iter()
                .enumerate()
                .map(|(i, coef)| {
                    let k = i + 1;
                    (coef + k as f64 * log_p + (blocks - k) as f64 * log_q).exp()
                })
                .sum::<f64>();
        if cdf > alpha {
            lower = p;
        } else {
            upper = p;
        }
    }
    upper
}

// All inputs are in [0,1]. Return an upper bound on the exact product.
fn probability_product_up(a: f64, b: f64) -> f64 {
    let rounded = a * b;
    if a == 0. || b == 0. || a == 1. || b == 1. {
        return rounded;
    }
    // Two binary64 significands have at most 106 product bits. At and above
    // 2^-968 their nonzero residual is representable, including subnormals.
    // Below it the fused residual may round to zero, so widen unconditionally.
    const EXACT_RESIDUAL_FROM: f64 = f64::from_bits(55_u64 << 52);
    if rounded < EXACT_RESIDUAL_FROM || a.mul_add(b, -rounded) > 0. {
        rounded.next_up().min(1.)
    } else {
        rounded
    }
}

fn probability_sum_up(a: f64, b: f64) -> f64 {
    let rounded = a + b;
    if rounded >= 1. {
        return 1.;
    }
    // Subtracting the larger operand is exact (Sterbenz). The smaller
    // operand is greater than the recovered part iff addition rounded down.
    if a.min(b) > rounded - a.max(b) {
        rounded.next_up()
    } else {
        rounded
    }
}

fn binomial_cdf_up(hits: usize, blocks: usize, cap: f64) -> f64 {
    if hits >= blocks || cap == 0. {
        return 1.;
    }
    if cap == 1. {
        return 0.;
    }
    let mut miss = 1. - cap;
    // If miss ≥ 1/2, 1−miss is exact. Otherwise 1−cap was already exact.
    if 1. - miss > cap {
        miss = miss.next_up();
    }
    if hits == 0 {
        let mut exponent = blocks;
        let mut base = miss;
        let mut result = 1.;
        while exponent > 0 {
            if exponent & 1 != 0 {
                result = probability_product_up(result, base);
            }
            exponent >>= 1;
            if exponent > 0 {
                base = probability_product_up(base, base);
            }
        }
        return result;
    }
    // Before observing blocks all inclusive CDF entries are one. Update in
    // reverse so both predecessors still belong to the previous block.
    let mut cdf = vec![1.; hits + 1];
    for seen in 0..blocks {
        for k in (1..=hits.min(seen)).rev() {
            cdf[k] = probability_sum_up(
                probability_product_up(miss, cdf[k]),
                probability_product_up(cap, cdf[k - 1]),
            );
        }
        cdf[0] = probability_product_up(miss, cdf[0]);
    }
    cdf[hits]
}

pub fn liquidation_allowed(hits: usize, blocks: usize, cap: f64, alpha: f64) -> bool {
    // At cap=1 every probability already meets the configured upper limit,
    // including the all-hits case where inverting the tail returns exactly 1.
    cap == 1. || binomial_cdf_up(hits, blocks, cap) <= alpha
}

pub fn tail_losses(losses: &mut [f64]) -> (f64, f64) {
    let n = losses.len();
    if n <= 100 {
        let worst = *losses
            .iter()
            .max_by(|a, b| a.total_cmp(b))
            .expect("nonempty loss sample");
        return (worst, worst);
    }

    // At the cutoff, empirical expected shortfall is cutoff + 100/n * sum(excess).
    // Equal values and the fractional atom each contribute zero excess.
    let (tail, cutoff, _) = losses.select_nth_unstable_by(n / 100, |a, b| b.total_cmp(a));
    let mut excess = 0.;
    let mut worst = *cutoff;
    for &loss in tail.iter() {
        excess += loss - *cutoff;
        worst = worst.max(loss);
    }
    let average = *cutoff + (100. / n as f64) * excess;
    (average.min(worst), worst)
}

// Reuse the same resampled time blocks for all candidates within this assessment.
pub struct Bootstrap {
    // Consecutive weights belong to independent draws of the same block.
    block_weights: Vec<f64>,
    draws: Vec<f64>,
    max_deficits: Vec<f64>,
    critical_index: usize,
}

pub struct Estimate {
    mean: f64,
    uncertainty: f64,
}

// SplitMix64 produces an identical sequence in live evaluations and replays.
fn next_block(state: &mut u64, blocks: usize) -> usize {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((u128::from(value ^ (value >> 31)) * blocks as u128) >> 64) as usize
}

impl Bootstrap {
    pub fn new(block_sizes: &[usize], alpha: f64) -> Option<Self> {
        // Double the rank budget only when needed. The smallest configured
        // alpha is 0.01 / 6; multiplying by either power of two is exact.
        let ranks = if alpha >= 1. / STANDARD_RANKS as f64 {
            STANDARD_RANKS
        } else {
            2 * STANDARD_RANKS
        };
        let draws = ranks - 1;
        // ceil(ranks * (1 - alpha)) - 1, computed from the smaller tail.
        let tail = (ranks as f64 * alpha) as usize;
        if !(1..=draws).contains(&tail) {
            return None;
        }
        let mut state = BOOTSTRAP_SEED;
        let mut block_weights = vec![0.; draws * block_sizes.len()];
        let mut counts = vec![0; block_sizes.len()];
        for draw in 0..draws {
            counts.fill(0);
            for _ in block_sizes {
                counts[next_block(&mut state, block_sizes.len())] += 1;
            }
            let total = counts
                .iter()
                .zip(block_sizes)
                .map(|(k, size)| k * size)
                .sum::<usize>();
            for (row, &count) in block_weights.chunks_exact_mut(draws).zip(&counts) {
                row[draw] = count as f64 / total as f64;
            }
        }
        Some(Self {
            block_weights,
            draws: vec![0.; draws],
            max_deficits: vec![0.; draws],
            critical_index: draws - tail,
        })
    }

    pub fn add(&mut self, blocks: &[Block]) -> Estimate {
        let n = blocks.iter().map(|b| b.observations).sum::<usize>() as f64;
        let mean = blocks.iter().map(|b| b.growth_sum).sum::<f64>() / n;
        let draw_count = self.draws.len();
        self.draws.fill(-0.); // f64::sum identity, including signed zeros.
        for (block, weights) in blocks
            .iter()
            .zip(self.block_weights.chunks_exact(draw_count))
        {
            for (draw, weight) in self.draws.iter_mut().zip(weights) {
                *draw += block.growth_sum * weight;
            }
        }
        let center = self.draws.iter().sum::<f64>() / draw_count as f64;
        let uncertainty = (self
            .draws
            .iter()
            .map(|draw| (draw - center).powi(2))
            .sum::<f64>()
            / (draw_count - 1) as f64)
            .sqrt();
        if uncertainty > f64::EPSILON {
            for (max, draw) in self.max_deficits.iter_mut().zip(&self.draws) {
                // Invert the centered bootstrap statistic for a lower confidence bound.
                *max = max.max((draw - mean) / uncertainty);
            }
        }
        Estimate { mean, uncertainty }
    }

    pub fn critical(mut self, floor: f64) -> f64 {
        let (_, critical, _) = self
            .max_deficits
            .select_nth_unstable_by(self.critical_index, f64::total_cmp);
        critical.max(floor)
    }
}

impl Estimate {
    pub fn lower(&self, critical: f64) -> f64 {
        self.mean - critical * self.uncertainty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empirical_shortfall_matches_lean_fractional_tail_examples() {
        #[derive(Deserialize)]
        struct TailCase {
            runs: Vec<(u32, usize)>,
            expected: (u32, u32),
            worst: u32,
        }
        let cases: Vec<TailCase> =
            serde_json::from_str(include_str!("../formal/tail-cases.json")).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let mut losses: Vec<_> = case
                .runs
                .into_iter()
                .flat_map(|(percent, count)| std::iter::repeat_n(f64::from(percent) / 100., count))
                .collect();
            let (cvar, worst) = tail_losses(&mut losses);
            let expected = f64::from(case.expected.0) / f64::from(case.expected.1) / 100.;
            assert!((cvar - expected).abs() <= 4. * f64::EPSILON * expected);
            assert_eq!(worst, f64::from(case.worst) / 100.);
            assert!(cvar <= worst);
            if losses.len() <= 100 {
                assert_eq!(cvar, worst);
            }
        }
        let tiny = f64::from_bits(1);
        assert_eq!(tail_losses(&mut [tiny; 10]), (tiny, tiny));
    }

    #[test]
    fn binomial_inversion_matches_lean_lower_tail_probabilities() {
        #[derive(Deserialize)]
        struct Case {
            blocks: usize,
            hits: usize,
            probability: [u32; 2],
            alpha: [u32; 2],
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../formal/liquidation-cases.json")).unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let p = f64::from(case.probability[0]) / f64::from(case.probability[1]);
            let alpha = f64::from(case.alpha[0]) / f64::from(case.alpha[1]);
            let upper = liquidation_upper(case.hits, case.blocks, alpha);
            // Nonzero counts use forty bisections of an interval of width at most one.
            assert!((upper - p).abs() <= 2_f64.powi(-40) + 8. * f64::EPSILON);
            assert!(liquidation_upper(case.hits, case.blocks, alpha / 2.) > p);
            assert!(liquidation_upper(case.hits, case.blocks, 2. * alpha) < p);
            assert!(!liquidation_allowed(case.hits, case.blocks, p, alpha / 2.));
            assert!(liquidation_allowed(case.hits, case.blocks, p, 2. * alpha));
            if case.probability == [1, 2] {
                assert!(liquidation_allowed(case.hits, case.blocks, p, alpha));
                assert!(!liquidation_allowed(
                    case.hits,
                    case.blocks,
                    p,
                    alpha.next_down()
                ));
            }
        }
        assert_eq!(liquidation_upper(0, 0, 0.05), 1.);
        assert_eq!(liquidation_upper(8, 8, 0.05), 1.);
    }

    #[test]
    fn outward_binomial_cdf_dominates_an_exact_integer_oracle() {
        // Independent PMF recurrence in integer units of 16^(-n). Even when
        // the numerator exceeds 53 bits, the comparison below is exact.
        for hits_per_16 in 0..=16_u128 {
            let cap = hits_per_16 as f64 / 16.;
            let mut masses = vec![1_u128];
            for n in 1..=30 {
                let mut next = vec![0_u128; n + 1];
                for (i, mass) in masses.into_iter().enumerate() {
                    next[i] += (16 - hits_per_16) * mass;
                    next[i + 1] += hits_per_16 * mass;
                }
                masses = next;
                let scale = (1_u128 << (4 * n)) as f64;
                let mut exact = 0;
                for (hits, mass) in masses.iter().enumerate() {
                    exact += mass;
                    let upper = binomial_cdf_up(hits, n, cap);
                    assert!((0. ..=1.).contains(&upper));
                    assert!((upper * scale) as u128 >= exact);
                    let below = (exact as f64 / scale).next_down();
                    if exact > 0 && cap < 1. {
                        assert!(!liquidation_allowed(hits, n, cap, below));
                    }
                }
            }
        }
        // High-precision dyadic caps can make even 1−cap inexact. Check
        // both sides of a rounding midpoint with exact 108-bit numerators.
        let d = 1_u128 << 54;
        for numerator in [1, 3, 5, (1 << 52) + 1, (1 << 52) + 3, (1 << 53) - 1] {
            let cap = numerator as f64 / d as f64;
            let q = d - numerator;
            for (hits, exact) in [(0, q * q), (1, q * q + 2 * q * numerator)] {
                let upper = binomial_cdf_up(hits, 2, cap);
                assert!((upper * (d * d) as f64) as u128 >= exact);
            }
        }
        // The exact complement of binary64 0.3 lies just above the rounded 0.7.
        assert!(!liquidation_allowed(0, 1, 0.3, 1. - 0.3));
        assert!(liquidation_allowed(0, 1, 0.3, (1_f64 - 0.3).next_up()));
        let tiny = f64::from_bits(1);
        assert_eq!(binomial_cdf_up(0, 512, tiny), 1.);
        assert!(binomial_cdf_up(0, 2048, 0.5) > 0.);
        assert!(binomial_cdf_up(1, 2048, 0.5) > 0.);
        assert!(!liquidation_allowed(0, 2, 1_f64.next_down(), 0.));
        assert!(liquidation_allowed(0, 2, 1., 0.));
        assert!(liquidation_allowed(2, 2, 1., 0.));
        assert!(!liquidation_allowed(2, 2, 1_f64.next_down(), 0.05));
        assert!(!liquidation_allowed(0, 0, 0.15, 0.05));
    }

    #[test]
    fn clustered_losses_reduce_evidence_and_control_the_block_tail() {
        assert_eq!(effective_blocks(&[1, 1, 1, 1]), 4.);
        assert_eq!(effective_blocks(&[4, 4]), 2.);
        assert!(effective_blocks(&[7, 1]) < 2.);
        assert!((liquidation_upper(0, 20, 0.05) - 0.1391).abs() < 0.0001);
        assert!(liquidation_upper(1, 20, 0.05) > liquidation_upper(0, 20, 0.05));
        assert!(liquidation_upper(0, 20, 0.001) > liquidation_upper(0, 20, 0.05));
        let mut losses = vec![0.; 150];
        losses[42] = 0.2;
        losses[66] = 0.1;
        let (cvar, worst) = tail_losses(&mut losses);
        assert!((cvar - 1. / 6.).abs() < 1e-12);
        assert_eq!(worst, 0.2);
    }

    #[test]
    fn resampling_is_deterministic_and_joint_critical_never_shrinks() {
        let sizes = vec![2; 24];
        let first: Vec<_> = (0..24)
            .map(|i| Block {
                observations: 2,
                growth_sum: i as f64 / 1000.,
                ..Block::default()
            })
            .collect();
        let second: Vec<_> = first.iter().rev().copied().collect();
        let assess = |with_second| {
            let mut bootstrap = Bootstrap::new(&sizes, 0.05).unwrap();
            let estimate = bootstrap.add(&first);
            if with_second {
                bootstrap.add(&second);
            }
            estimate.lower(bootstrap.critical(0.))
        };
        assert_eq!(assess(false), assess(false));
        assert!(assess(true) <= assess(false));
    }

    #[test]
    fn bootstrap_draws_match_scalar_resampling_bit_for_bit() {
        let sizes = [4, 1, 3, 5, 2];
        let blocks = sizes.map(|size| Block {
            observations: size,
            growth_sum: 0.3 - size as f64 / 7.,
            ..Block::default()
        });
        for alpha in [0.05 / 6., 0.01 / 6.] {
            let mut bootstrap = Bootstrap::new(&sizes, alpha).unwrap();
            bootstrap.add(&blocks);
            bootstrap.add(&blocks); // Each new candidate gets fresh draw totals.
            let mut state = BOOTSTRAP_SEED;
            for actual in bootstrap.draws {
                let mut counts = [0; 5];
                for _ in &blocks {
                    counts[next_block(&mut state, blocks.len())] += 1;
                }
                let n = sizes
                    .iter()
                    .zip(counts)
                    .map(|(size, k)| size * k)
                    .sum::<usize>();
                let scalar = blocks
                    .iter()
                    .zip(counts)
                    .map(|(block, k)| block.growth_sum * (k as f64 / n as f64))
                    .sum::<f64>();
                assert_eq!(scalar.to_bits(), actual.to_bits());
            }
        }
    }

    #[test]
    fn bootstrap_resolves_smallest_supported_tail_and_rejects_unattainable_ranks() {
        let critical = |alpha| {
            let mut bootstrap = Bootstrap::new(&[1], alpha)?;
            let draws = bootstrap.draws.len();
            bootstrap.max_deficits = (1..=draws).rev().map(|rank| rank as f64).collect();
            Some((draws, bootstrap.critical(0.)))
        };
        assert_eq!(critical(0.01 / 6.), Some((1023, 1023.)));
        assert_eq!(critical(0.05 / 6.), Some((511, 508.)));
        let boundary = 1. / STANDARD_RANKS as f64;
        assert_eq!(critical(boundary), Some((511, 511.)));
        assert_eq!(critical(boundary.next_down()), Some((1023, 1023.)));
        assert_eq!(critical(2. * boundary), Some((511, 510.)));
        assert_eq!(critical((2. * boundary).next_down()), Some((511, 511.)));
        let smallest = boundary / 2.;
        assert_eq!(critical(smallest), Some((1023, 1023.)));
        assert_eq!(critical(smallest.next_down()), None);
    }
}
