//! Decision evidence from completed, chronologically grouped paper scenarios.
use serde::{Deserialize, Serialize};

const STANDARD_RANKS: usize = 512;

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

// Finite-sample upper limit for blocks with any liquidation. Between-block independence is assumed.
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

pub fn tail_losses(losses: &mut [f64]) -> (f64, f64) {
    losses.sort_unstable_by(|a, b| b.total_cmp(a));
    let mass = losses.len() as f64 * 0.01;
    let full = mass.floor() as usize;
    let extra = (mass - full as f64) * losses.get(full).copied().unwrap_or(0.);
    let average = (losses[..full].iter().sum::<f64>() + extra) / mass;
    (average, losses[0])
}

// Reuse the same resampled time blocks for all candidates within this assessment.
pub struct Bootstrap {
    weights: Vec<Vec<f64>>,
    max_deficits: Vec<f64>,
    critical_index: usize,
}

pub struct Estimate {
    mean: f64,
    uncertainty: f64,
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
        // SplitMix64 produces an identical sequence in live evaluations and replays.
        let mut state = 0x3c54_da91_73e5_4b81_u64;
        let weights = (0..draws)
            .map(|_| {
                let mut weights = vec![0; block_sizes.len()];
                for _ in block_sizes {
                    state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                    let mut value = state;
                    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                    let index = ((u128::from(value ^ (value >> 31)) * block_sizes.len() as u128)
                        >> 64) as usize;
                    weights[index] += 1;
                }
                let total = weights
                    .iter()
                    .zip(block_sizes)
                    .map(|(weight, size)| weight * size)
                    .sum::<usize>() as f64;
                weights
                    .into_iter()
                    .map(|weight| weight as f64 / total)
                    .collect()
            })
            .collect();
        Some(Self {
            weights,
            max_deficits: vec![0.; draws],
            critical_index: draws - tail,
        })
    }

    pub fn add(&mut self, blocks: &[Block]) -> Estimate {
        let n = blocks.iter().map(|b| b.observations).sum::<usize>() as f64;
        let mean = blocks.iter().map(|b| b.growth_sum).sum::<f64>() / n;
        let draws: Vec<_> = self
            .weights
            .iter()
            .map(|weights| {
                blocks
                    .iter()
                    .zip(weights)
                    .map(|(block, weight)| block.growth_sum * weight)
                    .sum::<f64>()
            })
            .collect();
        let draw_count = draws.len();
        let center = draws.iter().sum::<f64>() / draw_count as f64;
        let uncertainty = (draws
            .iter()
            .map(|draw| (draw - center).powi(2))
            .sum::<f64>()
            / (draw_count - 1) as f64)
            .sqrt();
        if uncertainty > f64::EPSILON {
            for (max, draw) in self.max_deficits.iter_mut().zip(draws) {
                // Invert the centered bootstrap statistic for a lower confidence bound.
                *max = max.max((draw - mean) / uncertainty);
            }
        }
        Estimate { mean, uncertainty }
    }

    pub fn critical(mut self, floor: f64) -> f64 {
        self.max_deficits.sort_unstable_by(f64::total_cmp);
        self.max_deficits[self.critical_index].max(floor)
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
    fn bootstrap_resolves_smallest_supported_tail_and_rejects_unattainable_ranks() {
        let critical = |alpha| {
            let mut bootstrap = Bootstrap::new(&[1], alpha)?;
            let draws = bootstrap.weights.len();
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
