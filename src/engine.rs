use crate::{
    analysis::{Exposure, FeatureEngine, Features},
    audit::Audit,
    config::Config,
    market::{Book, Kind, Mark, MarketEvent, Quote},
    model::Assessment,
    news::{NewsEvent, Signal},
    Experiment,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Event {
    Market(MarketEvent),
    Economic(Signal),
    NewsStatus(String),
    Tick,
}

impl From<NewsEvent> for Event {
    fn from(event: NewsEvent) -> Self {
        match event {
            NewsEvent::Signal(signal) => Self::Economic(signal),
            NewsEvent::Status(status) => Self::NewsStatus(status.into()),
        }
    }
}

pub struct Engine {
    config: Config,
    experiment: Experiment,
    audit: Audit,
    book: Option<Book>,
    mark: Option<Mark>,
    feature_engine: FeatureEngine,
    features: Option<Features>,
    assessments: Vec<Assessment>,
    now: i64,
    last_publish: i64,
    last_decision: i64,
    fresh: bool,
    news_status: String,
    last_signal: Option<Signal>,
    last_signal_scope: Option<Exposure>,
}

impl Engine {
    pub fn new(config: Config, experiment: Experiment, audit: Audit) -> Self {
        let feature_engine = FeatureEngine::new(&config);
        let news_status = if config.news.enabled {
            "waiting for fresh news"
        } else {
            "disabled"
        };
        Self {
            config,
            experiment,
            audit,
            book: None,
            mark: None,
            feature_engine,
            features: None,
            assessments: Vec::new(),
            now: 0,
            last_publish: 0,
            last_decision: 0,
            fresh: false,
            news_status: news_status.into(),
            last_signal: None,
            last_signal_scope: None,
        }
    }

    pub fn clock(&self) -> i64 {
        self.now
    }

    pub fn fresh_quote(&self) -> Option<Quote> {
        self.quote().filter(|_| self.fresh)
    }

    pub fn into_model(self) -> crate::model::Model {
        self.experiment.model
    }

    fn quote(&self) -> Option<Quote> {
        self.book
            .zip(self.mark)
            .map(|(book, mark)| Quote { book, mark })
    }

    // Both live input and recorded input enter here in dequeue order and use the same event clock.
    pub fn step(&mut self, now: i64, event: Event) -> Result<bool> {
        ensure!(now >= self.now, "event clock moved backwards");
        self.now = now;
        let mut market_changed = false;
        match event {
            Event::Market(event) => match event {
                MarketEvent::Book(value) if self.book.is_none_or(|old| value.ts >= old.ts) => {
                    self.book = Some(value);
                    market_changed = true;
                }
                MarketEvent::Mark(value) if self.mark.is_none_or(|old| value.ts >= old.ts) => {
                    self.mark = Some(value);
                    market_changed = true;
                }
                MarketEvent::Quote(value)
                    if self.book.is_none_or(|old| value.book.ts >= old.ts)
                        && self.mark.is_none_or(|old| value.mark.ts >= old.ts) =>
                {
                    self.book = Some(value.book);
                    self.mark = Some(value.mark);
                    market_changed = true;
                }
                MarketEvent::Book(_) | MarketEvent::Mark(_) | MarketEvent::Quote(_) => {}
                MarketEvent::Down(Kind::Book) => self.book = None,
                MarketEvent::Down(Kind::Mark) => self.mark = None,
                MarketEvent::Candles(candles) => self.feature_engine.set_candles(&candles),
                MarketEvent::Interest(value) => self.feature_engine.set_interest(value),
            },
            Event::Economic(signal) => {
                self.audit.write("economic_event", &signal)?;
                self.last_signal_scope = self.feature_engine.add_signal(signal.clone());
                self.last_signal = Some(signal);
            }
            Event::NewsStatus(status) => self.news_status = status,
            Event::Tick => {}
        }

        let c = &self.config;
        let quote = self.quote();
        let fresh = quote.is_some_and(|q| q.fresh(now, c.stale_ms));
        let Experiment { portfolios, model } = &mut self.experiment;
        if !fresh && self.fresh {
            model.discard_inflight();
            self.features = None;
            self.assessments.clear();
            self.audit.write(
                "data_gap",
                &json!({"reason":"stale quotes", "portfolio_positions_retained":true}),
            )?;
        }
        self.fresh = fresh;
        let publish = now - self.last_publish >= 1000;
        if let Some(q) = quote.filter(|_| fresh) {
            if market_changed {
                for portfolio in portfolios.iter_mut() {
                    portfolio.advance(q, now, c, &mut self.audit)?;
                }
                model.advance(q, now, c);
            }
            if publish {
                let current = self.feature_engine.observe(q, now);
                model.maybe_sample(current.context, q, now, c);
                self.features = Some(current);
                if now - self.last_decision >= 5000 || self.assessments.is_empty() {
                    self.last_decision = now;
                    self.assessments.clear();
                    for portfolio in portfolios.iter_mut() {
                        self.assessments.push(portfolio.assess(
                            model,
                            current,
                            q,
                            now,
                            c,
                            &mut self.audit,
                        )?);
                    }
                }
                for portfolio in portfolios.iter_mut() {
                    portfolio.record(now);
                }
            }
        }
        if publish {
            self.last_publish = now;
        }
        Ok(publish)
    }

    pub fn snapshot(&self) -> Value {
        let Experiment { portfolios, model } = &self.experiment;
        json!({
            "paper_only":true, "exchange":self.config.exchange, "symbol":self.config.symbol, "unit":"USDT", "timestamp_ms":self.now, "fresh":self.fresh,
            "quote":self.quote(), "features":self.features, "news_status":self.news_status,
            "last_signal":self.last_signal, "last_signal_scope":self.last_signal_scope,
            "calibration":{
                "completed":model.completed, "rejected":model.rejected, "discarded":model.discarded,
                "pending":model.pending(), "observations":model.observations(),
                "semantic_events":model.semantic_observations(), "min_samples":self.config.min_samples,
            },
            "paper_trials":model.trial_coverage,
            "assessments":self.assessments, "evaluation":model.evaluation(),
            "baseline_evaluation":model.baseline_evaluation(), "portfolios":portfolios,
        })
    }

    pub fn suspend(mut self) -> Result<Experiment> {
        self.experiment.suspend(&mut self.audit)?;
        Ok(self.experiment)
    }
}
