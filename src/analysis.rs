use crate::{
    market::{Candle, Interest, Quote},
    news::Signal,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Technical {
    pub sma20: f64,
    pub ema12: f64,
    pub ema26: f64,
    pub rsi14: f64,
    pub macd: f64,
    pub macd_signal: f64,
    pub atr14: f64,
    pub bollinger_lower: f64,
    pub bollinger_upper: f64,
    pub vwap20: Option<f64>,
    pub support20: f64,
    pub resistance20: f64,
    pub volume_delta20: f64,
    pub historical_volatility_bps: f64,
    pub candle_close_ms: i64,
    #[serde(skip)]
    volume20: f64,
}

impl Technical {
    fn from_candles(candles: &[Candle]) -> Option<Self> {
        if candles.len() < 35
            || !candles
                .windows(2)
                .all(|p| p[1].close_ms - p[0].close_ms == 60_000)
        {
            return None;
        }
        let last = candles.last()?;
        let recent = &candles[candles.len() - 20..];
        let prior = &candles[candles.len() - 21..candles.len() - 1];
        let sma20 = recent.iter().map(|b| b.close).sum::<f64>() / 20.;
        let deviation = (recent
            .iter()
            .map(|b| (b.close - sma20).powi(2))
            .sum::<f64>()
            / 20.)
            .sqrt();
        let returns: Vec<_> = candles[candles.len() - 21..]
            .windows(2)
            .map(|pair| (pair[1].close / pair[0].close - 1.) * 10_000.)
            .collect();
        let mean = returns.iter().sum::<f64>() / 20.;
        let volatility = (returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / 19.).sqrt();
        let volume20 = recent.iter().map(|b| b.volume).sum::<f64>();
        let vwap20 =
            (volume20 > 0.).then(|| recent.iter().map(|b| b.quote_volume).sum::<f64>() / volume20);
        let volume_delta20 = recent.iter().map(|b| 2. * b.taker_buy - b.volume).sum();

        let mut ema12 = candles[0].close;
        let mut ema26 = ema12;
        let mut macd_signal = 0.;
        let (mut gain, mut loss, mut atr14) = (0., 0., 0.);
        for (i, pair) in candles.windows(2).enumerate() {
            let (prev, bar) = (pair[0], pair[1]);
            ema12 += (bar.close - ema12) * (2. / 13.);
            ema26 += (bar.close - ema26) * (2. / 27.);
            macd_signal += (ema12 - ema26 - macd_signal) * (2. / 10.);
            let change = bar.close - prev.close;
            let range = (bar.high - bar.low)
                .max((bar.high - prev.close).abs())
                .max((bar.low - prev.close).abs());
            if i < 14 {
                gain += change.max(0.);
                loss += (-change).max(0.);
                atr14 += range;
                if i == 13 {
                    gain /= 14.;
                    loss /= 14.;
                    atr14 /= 14.;
                }
            } else {
                gain += (change.max(0.) - gain) / 14.;
                loss += ((-change).max(0.) - loss) / 14.;
                atr14 += (range - atr14) / 14.;
            }
        }
        let rsi14 = if gain + loss > 0. {
            100. * gain / (gain + loss)
        } else {
            50.
        };
        Some(Self {
            sma20,
            ema12,
            ema26,
            rsi14,
            macd: ema12 - ema26,
            macd_signal,
            atr14,
            vwap20,
            bollinger_lower: sma20 - 2. * deviation,
            bollinger_upper: sma20 + 2. * deviation,
            support20: prior.iter().map(|b| b.low).fold(f64::INFINITY, f64::min),
            resistance20: prior
                .iter()
                .map(|b| b.high)
                .fold(f64::NEG_INFINITY, f64::max),
            volume_delta20,
            historical_volatility_bps: volatility,
            candle_close_ms: last.close_ms,
            volume20,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Context {
    pub market: Option<[Option<f64>; 6]>,
    pub economics: Option<[Option<f64>; 6]>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Features {
    pub technical: Option<Technical>,
    pub imbalance: f64,
    pub spread_bps: f64,
    pub funding_bps: f64,
    pub open_interest: Option<f64>,
    pub open_interest_change_pct: Option<f64>,
    pub news_count: usize,
    pub context: Context,
}

#[derive(Default)]
pub struct FeatureEngine {
    technical: Option<Technical>,
    interest: Option<(Interest, Option<f64>)>,
    signals: VecDeque<Signal>,
}

impl FeatureEngine {
    pub fn set_candles(&mut self, candles: &[Candle]) {
        if let Some(view) = Technical::from_candles(candles) {
            if self
                .technical
                .is_none_or(|old| view.candle_close_ms >= old.candle_close_ms)
            {
                self.technical = Some(view);
            }
        }
    }

    pub fn set_interest(&mut self, value: Interest) {
        let change = match self.interest {
            Some((prior, _)) if value.ts <= prior.ts => return,
            Some((prior, _)) if value.ts - prior.ts <= 90_000 => {
                Some((value.quantity / prior.quantity - 1.) * 100.)
            }
            _ => None,
        };
        self.interest = Some((value, change));
    }

    pub fn add_signal(&mut self, signal: Signal) {
        if self.signals.len() == 256 {
            self.signals.pop_front();
        }
        self.signals.push_back(signal);
    }

    pub fn observe(&mut self, quote: Quote, now: i64) -> Features {
        let technical = self
            .technical
            .filter(|t| (0..=90_000).contains(&(now - t.candle_close_ms)));
        let interest = self
            .interest
            .filter(|(i, _)| (0..=90_000).contains(&(now - i.ts)));
        let imbalance =
            (quote.book.bid_qty - quote.book.ask_qty) / (quote.book.bid_qty + quote.book.ask_qty);
        let funding_bps = quote.mark.rate * 10_000.;
        let market = technical.map(|t| {
            [
                Some((t.macd / t.atr14.max(quote.mid() / 10_000.) / 4.).clamp(-1., 1.)),
                Some((t.historical_volatility_bps / 20.).clamp(0., 1.)),
                (t.volume20 > 0.).then(|| (t.volume_delta20 / t.volume20).clamp(-1., 1.)),
                Some(imbalance),
                Some((funding_bps / 10.).clamp(-1., 1.)),
                interest.and_then(|(_, change)| change.map(|x| (x / 2.).clamp(-1., 1.))),
            ]
        });

        self.signals
            .retain(|s| now >= s.received_ms && now - s.published_ms < s.event.duration_ms());
        let mut sums = [0.; 6];
        let mut weights = [0.; 6];
        let mut news_count = 0;
        for signal in &self.signals {
            let age = (now - signal.published_ms).max(0) as f64;
            let time_weight = 1. - age / signal.event.duration_ms() as f64;
            let weight = time_weight
                * signal.relevance
                * signal.novelty
                * signal.event.severity
                * (1. - signal.event.uncertainty);
            if weight <= 0. {
                continue;
            }
            let mut observed = false;
            for (i, effect) in signal.event.effects.values().into_iter().enumerate() {
                if let Some(value) = effect {
                    sums[i] += value * weight;
                    weights[i] += weight;
                    observed = true;
                }
            }
            news_count += usize::from(observed);
        }
        let economics = (news_count > 0).then(|| {
            std::array::from_fn(|i| (weights[i] > 0.).then(|| sums[i] / weights[i].max(1.)))
        });

        Features {
            technical,
            imbalance,
            spread_bps: quote.spread_bps(),
            funding_bps,
            open_interest: interest.map(|(i, _)| i.quantity),
            open_interest_change_pct: interest.and_then(|(_, change)| change),
            news_count,
            context: Context { market, economics },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indicators_use_trade_volume_and_exclude_latest_bar_from_levels() {
        let mut bars: Vec<_> = (0..40)
            .map(|i| Candle {
                close_ms: 60_000 * i,
                high: 102.,
                low: 98.,
                close: 100.,
                volume: 4.,
                quote_volume: 400.,
                taker_buy: 3.,
            })
            .collect();
        let flat = Technical::from_candles(&bars).unwrap();
        assert_eq!(flat.rsi14, 50.);
        assert_eq!(flat.macd, 0.);
        assert_eq!(flat.atr14, 4.);
        assert_eq!(flat.vwap20, Some(100.));
        assert_eq!(flat.volume_delta20, 40.);
        bars.last_mut().unwrap().high = 110.;
        assert_eq!(Technical::from_candles(&bars).unwrap().resistance20, 102.);
        bars.remove(20);
        assert!(Technical::from_candles(&bars).is_none());
    }
}
