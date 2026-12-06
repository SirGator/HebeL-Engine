use crate::{
    config::Config,
    economics::{EconomicEvent, EventKind, ECONOMIC_CHANNELS},
    market::{Candle, Interest, Quote},
    news::Signal,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrendRegime {
    Falling,
    Sideways,
    Rising,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VolatilityRegime {
    Quiet,
    Normal,
    Elevated,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MarketRegime {
    pub trend: TrendRegime,
    pub volatility: VolatilityRegime,
}

impl MarketRegime {
    fn classify(normalized_trend: f64, relative_volatility: f64) -> Self {
        let trend = if normalized_trend > 0.5 {
            TrendRegime::Rising
        } else if normalized_trend < -0.5 {
            TrendRegime::Falling
        } else {
            TrendRegime::Sideways
        };
        let volatility = if relative_volatility > 1.5 {
            VolatilityRegime::Elevated
        } else if relative_volatility < 2. / 3. {
            VolatilityRegime::Quiet
        } else {
            VolatilityRegime::Normal
        };
        Self { trend, volatility }
    }
}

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
    pub volume_delta20: Option<f64>,
    pub historical_volatility_bps: f64,
    pub candle_close_ms: i64,
    #[serde(skip)]
    volume20: f64,
    #[serde(skip)]
    regime: MarketRegime,
}

fn realized_volatility(candles: &[Candle]) -> f64 {
    let returns: Vec<_> = candles
        .windows(2)
        .map(|pair| (pair[1].close / pair[0].close - 1.) * 10_000.)
        .collect();
    let n = returns.len() as f64;
    let mean = returns.iter().sum::<f64>() / n;
    (returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n - 1.)).sqrt()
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
        let split = candles.len() - 21;
        // The periods share a boundary price but have no returns in common.
        let volatility = realized_volatility(&candles[split..]);
        let prior_volatility = realized_volatility(&candles[..=split]);
        let volume20 = recent.iter().map(|b| b.volume).sum::<f64>();
        let vwap20 =
            (volume20 > 0.).then(|| recent.iter().map(|b| b.quote_volume).sum::<f64>() / volume20);
        let volume_delta20 = recent
            .iter()
            .map(|b| b.taker_buy.map(|buy| 2. * buy - b.volume))
            .sum();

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
        let macd = ema12 - ema26;
        let regime = MarketRegime::classify(
            macd / atr14.max(last.close / 10_000.),
            volatility.max(0.01) / prior_volatility.max(0.01),
        );
        Some(Self {
            sma20,
            ema12,
            ema26,
            rsi14,
            macd,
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
            regime,
        })
    }
}

pub const ECONOMIC_SCOPES: usize = 3;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Exposure {
    Instrument,
    RelatedMarket,
    Macroeconomy,
}

impl Exposure {
    fn index(self) -> usize {
        match self {
            Self::Instrument => 0,
            Self::RelatedMarket => 1,
            Self::Macroeconomy => 2,
        }
    }
}

struct ExposureRules {
    instrument: BTreeSet<String>,
    related_market: BTreeSet<String>,
    macroeconomy: BTreeSet<String>,
}

fn normalized_entity(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl ExposureRules {
    fn new(config: &Config) -> Self {
        let symbol = config.symbol.to_ascii_uppercase();
        let exposure = config
            .news
            .exposures
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let aliases = |names: Vec<String>| {
            names
                .into_iter()
                .map(|name| normalized_entity(&name))
                .collect()
        };
        let mut instrument: BTreeSet<_> = aliases(exposure.instrument);
        instrument.insert(normalized_entity(&symbol));
        Self {
            instrument,
            related_market: aliases(exposure.related_market),
            macroeconomy: aliases(exposure.macroeconomy),
        }
    }

    fn classify(&self, event: &EconomicEvent) -> Option<Exposure> {
        let name = normalized_entity(&event.affected_entity);
        if name.is_empty() || name == "unknown" {
            return None;
        }
        if self.instrument.contains(&name) {
            Some(Exposure::Instrument)
        } else if self.related_market.contains(&name) {
            Some(Exposure::RelatedMarket)
        } else if self.macroeconomy.contains(&name)
            && matches!(
                event.event,
                EventKind::MonetaryPolicy
                    | EventKind::FiscalPolicy
                    | EventKind::MacroRelease
                    | EventKind::Regulation
            )
        {
            Some(Exposure::Macroeconomy)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct SemanticContext {
    pub scopes: [[Option<f64>; ECONOMIC_CHANNELS]; ECONOMIC_SCOPES],
    pub dominant_event: u64,
    #[serde(default)]
    pub dominant_kind: Option<EventKind>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Context {
    pub market: Option<[Option<f64>; 6]>,
    #[serde(default)]
    pub semantic: Option<SemanticContext>,
    #[serde(default)]
    pub market_regime: Option<MarketRegime>,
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

pub struct FeatureEngine {
    exposures: ExposureRules,
    technical: Option<Technical>,
    interest: Option<(Interest, Option<f64>)>,
    signals: VecDeque<(Signal, Exposure, u64)>,
}

impl FeatureEngine {
    pub fn new(config: &Config) -> Self {
        Self {
            exposures: ExposureRules::new(config),
            technical: None,
            interest: None,
            signals: VecDeque::new(),
        }
    }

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

    pub fn add_signal(&mut self, signal: Signal) -> Option<Exposure> {
        let exposure = self.exposures.classify(&signal.event)?;
        let key = u64::from_str_radix(&signal.id, 16).ok()?;
        if let Some((_, previous, _)) = self.signals.iter().find(|(_, _, id)| *id == key) {
            return Some(*previous);
        }
        if self.signals.len() == 256 {
            self.signals.pop_front();
        }
        self.signals.push_back((signal, exposure, key));
        Some(exposure)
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
                t.volume_delta20
                    .filter(|_| t.volume20 > 0.)
                    .map(|delta| (delta / t.volume20).clamp(-1., 1.)),
                Some(imbalance),
                Some((funding_bps / 10.).clamp(-1., 1.)),
                interest.and_then(|(_, change)| change.map(|x| (x / 2.).clamp(-1., 1.))),
            ]
        });

        self.signals.retain(|(signal, _, _)| {
            now.saturating_sub(signal.published_ms) < signal.event.duration_ms()
        });
        let mut sums = [[0.; ECONOMIC_CHANNELS]; ECONOMIC_SCOPES];
        let mut weights = [[0.; ECONOMIC_CHANNELS]; ECONOMIC_SCOPES];
        let mut news_count = 0;
        let mut dominant = None;
        for (signal, exposure, key) in &self.signals {
            if now < signal.received_ms {
                continue;
            }
            let age = now.saturating_sub(signal.published_ms).max(0) as f64;
            let time_weight = 1. - age / signal.event.duration_ms() as f64;
            let weight = time_weight
                * signal.relevance
                * signal.novelty
                * signal.event.severity
                * (1. - signal.event.uncertainty);
            if weight <= 0. {
                continue;
            }
            let scope = exposure.index();
            let mut observed = false;
            for (i, effect) in signal.event.effects.values().into_iter().enumerate() {
                if let Some(value) = effect {
                    sums[scope][i] += value * weight;
                    weights[scope][i] += weight;
                    observed = true;
                }
            }
            if observed {
                news_count += 1;
                if dominant.is_none_or(|(_, _, previous)| weight >= previous) {
                    dominant = Some((*key, signal.event.event, weight));
                }
            }
        }
        let semantic = dominant.map(|(dominant_event, event, _)| SemanticContext {
            dominant_event,
            dominant_kind: (event != EventKind::Other).then_some(event),
            scopes: std::array::from_fn(|scope| {
                std::array::from_fn(|i| {
                    (weights[scope][i] > 0.).then(|| sums[scope][i] / weights[scope][i].max(1.))
                })
            }),
        });

        Features {
            technical,
            imbalance,
            spread_bps: quote.spread_bps(),
            funding_bps,
            open_interest: interest.map(|(i, _)| i.quantity),
            open_interest_change_pct: interest.and_then(|(_, change)| change),
            news_count,
            context: Context {
                market,
                semantic,
                market_regime: technical.map(|view| view.regime),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{Book, Mark};
    use serde_json::json;

    #[test]
    fn volatility_regime_compares_disjoint_closed_candle_returns() {
        let mut price = 100.;
        let bars: Vec<_> = (0..40)
            .map(|i| {
                if i >= 20 {
                    price += if i % 2 == 0 { 0.5 } else { 2. };
                }
                Candle {
                    close_ms: 60_000 * i,
                    open: None,
                    high: price + 0.1,
                    low: price - 0.1,
                    close: price,
                    volume: 1.,
                    quote_volume: price,
                    taker_buy: Some(0.5),
                }
            })
            .collect();
        let view = Technical::from_candles(&bars).unwrap();
        assert_eq!(view.regime.trend, TrendRegime::Rising);
        assert_eq!(view.regime.volatility, VolatilityRegime::Elevated);
    }

    #[test]
    fn asset_aggregation_uses_configured_entities_and_separates_exposures() -> anyhow::Result<()> {
        let config = Config::parse(include_str!("../config.toml"))?;
        let mut engine = FeatureEngine::new(&config);
        let now = 100_000;
        let event = |id, entity, kind, demand| {
            serde_json::from_value::<Signal>(json!({
                "id": id, "source": "fixture", "published_ms": now, "received_ms": now,
                "relevance": 1., "novelty": 1., "model": "fixture", "embedding_model": "fixture",
                "event": {
                    "event": kind, "affected_entity": entity, "severity": 1., "uncertainty": 0.,
                    "expected_duration_hours": 1.,
                    "effects": {"customer_demand": demand, "production_capacity": "unknown",
                        "production_costs": "unknown", "market_liquidity": "unknown",
                        "financing_costs": "unknown", "available_supply": "unknown",
                        "regulatory_risk": "increase"}
                }
            }))
        };
        assert_eq!(
            engine.add_signal(event("1", "Unrelated company", "corporate", "decrease")?),
            None
        );
        assert_eq!(
            engine.add_signal(event("2", "Federal Reserve", "corporate", "decrease")?),
            None
        );
        assert_eq!(
            engine.add_signal(event("3", "BTC-USDT", "demand_shift", "increase")?),
            Some(Exposure::Instrument)
        );
        assert_eq!(
            engine.add_signal(event("4", "U.S. economy", "macro_release", "decrease")?),
            Some(Exposure::Macroeconomy)
        );
        assert_eq!(
            engine.add_signal(event("3", "Bitcoin", "demand_shift", "decrease")?),
            Some(Exposure::Instrument)
        );
        let quote = Quote {
            book: Book {
                bid: 100.,
                ask: 101.,
                bid_qty: 1.,
                ask_qty: 1.,
                ts: now,
                recv: now,
            },
            mark: Mark {
                price: 100.,
                rate: 0.,
                next: 0,
                ts: now,
                recv: now,
            },
        };
        let features = engine.observe(quote, now);
        assert_eq!(features.news_count, 2);
        let semantic = features.context.semantic.unwrap();
        assert_eq!(semantic.dominant_kind, Some(EventKind::MacroRelease));
        assert_eq!(semantic.scopes[0][0], Some(1.));
        assert_eq!(semantic.scopes[1][0], None);
        assert_eq!(semantic.scopes[2][0], Some(-1.));
        assert_eq!(semantic.scopes[0][7], Some(1.));
        Ok(())
    }

    #[test]
    fn indicators_use_trade_volume_and_exclude_latest_bar_from_levels() {
        let mut bars: Vec<_> = (0..40)
            .map(|i| Candle {
                close_ms: 60_000 * i,
                open: None,
                high: 102.,
                low: 98.,
                close: 100.,
                volume: 4.,
                quote_volume: 400.,
                taker_buy: Some(3.),
            })
            .collect();
        let flat = Technical::from_candles(&bars).unwrap();
        assert_eq!(flat.rsi14, 50.);
        assert_eq!(flat.macd, 0.);
        assert_eq!(flat.atr14, 4.);
        assert_eq!(flat.vwap20, Some(100.));
        assert_eq!(flat.volume_delta20, Some(40.));
        bars.last_mut().unwrap().high = 110.;
        assert_eq!(Technical::from_candles(&bars).unwrap().resistance20, 102.);
        bars.remove(20);
        assert!(Technical::from_candles(&bars).is_none());
    }
}
