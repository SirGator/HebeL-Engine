mod analysis;
mod audit;
mod checkpoint;
mod config;
mod economics;
mod engine;
mod market;
mod model;
mod news;
mod paper;
mod replay;

use analysis::Features;
use anyhow::{ensure, Context, Result};
use axum::{extract::State, response::Html, routing::get, Json, Router};
use config::Config;
use engine::{Engine, Event};
use market::{now_ms, Kind, MarketEvent, Quote};
use model::{Assessment, Choice, Mode, Model};
use news::NewsEvent;
use paper::{Outcome, Trade};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, RwLock};

#[derive(Deserialize, Serialize)]
struct Portfolio {
    name: String,
    mode: Mode,
    balance: f64,
    peak: f64,
    drawdown: f64,
    max_drawdown: f64,
    trades: u64,
    wins: u64,
    liquidations: u64,
    positive: f64,
    negative: f64,
    fees: f64,
    funding: f64,
    halted: bool,
    trade: Option<Trade>,
    last_choice: Option<Choice>,
    equity: f64,
    history: VecDeque<(i64, f64)>,
    last_reason: String,
}
impl Portfolio {
    fn new(mode: Mode, start: f64) -> Self {
        Self {
            name: mode.label().into(),
            mode,
            balance: start,
            peak: start,
            drawdown: 0.,
            max_drawdown: 0.,
            trades: 0,
            wins: 0,
            liquidations: 0,
            positive: 0.,
            negative: 0.,
            fees: 0.,
            funding: 0.,
            halted: false,
            trade: None,
            last_choice: None,
            equity: start,
            history: VecDeque::new(),
            last_reason: "warming up".into(),
        }
    }
    fn mark(&mut self, q: Quote, c: &Config) {
        self.equity = self.balance
            + self
                .trade
                .as_ref()
                .map(|t| t.unrealized(q, c))
                .unwrap_or(0.);
        self.peak = self.peak.max(self.equity);
        self.drawdown = ((self.peak - self.equity) / self.peak).max(0.);
        self.max_drawdown = self.max_drawdown.max(self.drawdown);
        if self.drawdown >= c.max_drawdown_fraction || self.equity <= 0. {
            self.halted = true;
        }
    }
    fn advance(&mut self, q: Quote, now: i64, c: &Config, audit: &mut audit::Audit) -> Result<()> {
        if let Some(t) = self.trade.as_mut() {
            // Risk halt applies to pending entries as well. Existing positions are closed after simulated latency.
            if self.halted && t.entry.is_none() {
                self.trade = None;
                self.last_reason = "risk halt; cancelled".into();
                return Ok(());
            }
            if self.halted && t.exit_request.is_none() {
                t.exit_request = Some(("drawdown halt".into(), now + c.latency_ms));
            }
            let was_open = t.entry.is_some();
            let result = t.advance(q, now, c);
            if !was_open && t.entry.is_some() {
                audit.write("entry", &json!({"portfolio":self.name,"trade":t}))?;
            }
            match result {
                Outcome::Pending => {}
                Outcome::Rejected(r) => {
                    self.last_reason = r.into();
                    audit.write("rejected", &json!({"portfolio":self.name,"reason":r}))?;
                    self.trade = None;
                }
                Outcome::Closed(r) => {
                    self.balance += r.net;
                    self.trades += 1;
                    self.wins += (r.net > 0.) as u64;
                    self.liquidations += (r.reason == "liquidation") as u64;
                    self.positive += r.net.max(0.);
                    self.negative += (-r.net).max(0.);
                    self.fees += r.fees;
                    self.funding += r.funding;
                    self.last_reason = r.reason.clone();
                    audit.write(
                        "closed",
                        &json!({"portfolio":self.name,"result":r,"balance":self.balance}),
                    )?;
                    self.trade = None;
                }
            }
        }
        self.mark(q, c);
        Ok(())
    }
    fn assess(
        &mut self,
        model: &Model,
        features: Features,
        q: Quote,
        now: i64,
        c: &Config,
        audit: &mut audit::Audit,
    ) -> Result<Assessment> {
        let eligible_equity = if self.halted || self.trade.is_some() {
            0.
        } else {
            self.equity
        };
        let mut assessment = model.assess(self.mode, features.context, q, eligible_equity, c);
        if self.halted || self.trade.is_some() {
            assessment.reason = if self.halted {
                "portfolio risk halt"
            } else {
                "position open or pending"
            };
            return Ok(assessment);
        }
        self.last_choice = assessment.choice;
        if let Some(choice) = self.last_choice {
            self.trade = Some(Trade::new(choice.plan, now));
            self.last_reason = "entry pending".into();
            audit.write(
                "decision",
                &json!({
                    "portfolio": self.name, "choice": choice, "features": features, "quote": q,
                    "forecast": assessment.forecast.as_ref(),
                }),
            )?;
        } else {
            self.last_reason = assessment.reason.into();
        }
        Ok(assessment)
    }
    fn record(&mut self, now: i64) {
        if self
            .history
            .back()
            .map(|(t, _)| now - *t >= 5000)
            .unwrap_or(true)
        {
            self.history.push_back((now, self.equity));
            if self.history.len() > 720 {
                self.history.pop_front();
            }
        }
    }
}
struct Experiment {
    portfolios: Vec<Portfolio>,
    model: Model,
}

impl Experiment {
    fn new(config: &Config) -> Self {
        let portfolios = Mode::ALL
            .into_iter()
            .map(|mode| Portfolio::new(mode, config.start_balance))
            .collect();
        Self {
            portfolios,
            model: Model::default(),
        }
    }

    fn resume(saved: checkpoint::Checkpoint) -> Result<(String, Config, Self)> {
        let config = Config::parse(&saved.configuration).context("checkpoint configuration")?;
        let model = Model::resume(saved.calibration, &config)?;
        let mut portfolios = saved.portfolios;
        ensure!(
            portfolios.len() == Mode::ALL.len()
                && portfolios
                    .iter()
                    .zip(Mode::ALL)
                    .all(|(p, mode)| p.mode == mode),
            "checkpoint has incompatible paper portfolios"
        );
        for trade in portfolios.iter_mut().filter_map(|p| p.trade.as_mut()) {
            ensure!(
                trade.entry.is_some(),
                "checkpoint contains an unfilled portfolio entry"
            );
            trade.reset_funding_baseline();
        }
        Ok((saved.configuration, config, Self { portfolios, model }))
    }

    fn suspend(&mut self, audit: &mut audit::Audit) -> Result<()> {
        let discarded = self.model.pending();
        self.model.discard_inflight();
        for portfolio in &mut self.portfolios {
            if portfolio
                .trade
                .as_ref()
                .is_some_and(|trade| trade.entry.is_none())
            {
                portfolio.trade = None;
                portfolio.last_reason = "pending entry cancelled on shutdown".into();
                audit.write(
                    "rejected",
                    &json!({
                        "portfolio": portfolio.name,
                        "reason": portfolio.last_reason,
                    }),
                )?;
            }
        }
        audit.write("suspended", &json!({"discarded_shadow_samples": discarded}))
    }
}

type Shared = Arc<RwLock<Value>>;
async fn dashboard() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}
async fn status(State(s): State<Shared>) -> Json<Value> {
    Json(s.read().await.clone())
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

async fn run_live(
    mut engine: Engine,
    shared: Shared,
    mut market_rx: mpsc::Receiver<MarketEvent>,
    mut news_rx: mpsc::Receiver<NewsEvent>,
    mut recorder: Option<replay::Recorder>,
) -> Result<Experiment> {
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        let event = tokio::select! {
            result = &mut shutdown => {
                result.context("listen for shutdown signal")?;
                let experiment = engine.suspend()?;
                if let Some(recorder) = recorder {
                    recorder.finish()?.get_ref().sync_all()?;
                }
                return Ok(experiment);
            }
            event = market_rx.recv() => Event::Market(event.context("market workers terminated")?),
            Some(event) = news_rx.recv() => Event::from(event),
            _ = ticker.tick() => Event::Tick,
        };
        let now = now_ms().max(engine.clock());
        if let Some(recorder) = &mut recorder {
            recorder
                .event(now, &event)
                .context("record simulation input")?;
        }
        if engine.step(now, event)? {
            *shared.write().await = engine.snapshot();
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref().is_some_and(|arg| arg == "--replay") {
        let input = PathBuf::from(args.next().context("--replay requires a recording path")?);
        ensure!(
            args.next().is_none(),
            "usage: semantic-leverage-engine --replay <run or replay.jsonl>"
        );
        return replay::print_report(&input);
    }
    let record = first.as_deref().is_some_and(|arg| arg == "--record");
    let config_or_resume = if record { args.next() } else { first };
    let (path, resumed_from) = match config_or_resume {
        Some(flag) if flag == "--resume" => {
            let run = PathBuf::from(args.next().context("--resume requires a run directory")?);
            (run.join("config.toml"), Some(run))
        }
        value => (
            value.map_or_else(|| PathBuf::from("config.toml"), PathBuf::from),
            None,
        ),
    };
    ensure!(
        args.next().is_none() && !(record && resumed_from.is_some()),
        "usage: semantic-leverage-engine [[--record] [config.toml] | --resume <run> | --replay <recording>]"
    );
    let (configuration, c, experiment) = if let Some(run) = &resumed_from {
        Experiment::resume(checkpoint::Checkpoint::read(run)?)?
    } else {
        let configuration =
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let c =
            Config::parse(&configuration).with_context(|| format!("parse {}", path.display()))?;
        let experiment = Experiment::new(&c);
        (configuration, c, experiment)
    };
    let listener = tokio::net::TcpListener::bind(c.listen)
        .await
        .with_context(|| format!("bind dashboard to {}", c.listen))?;
    let dir = PathBuf::from("runs").join(format!(
        "{}-{}",
        chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ"),
        std::process::id()
    ));
    let mut audit = audit::Audit::new(&dir)?;
    std::fs::write(dir.join("config.toml"), &configuration)?;
    let recorder = record
        .then(|| replay::Recorder::open(&dir, &configuration))
        .transpose()?;
    audit.write(
        "session",
        &json!({
            "symbol": c.symbol,
            "paper_only": true,
            "config": path.to_string_lossy(),
            "model_version": env!("CARGO_PKG_VERSION"),
            "recording": record,
            "resumed_from": resumed_from.as_ref().map(|run| run.to_string_lossy()),
        }),
    )?;
    let shared = Arc::new(RwLock::new(
        json!({"paper_only":true,"fresh":false,"portfolios":[]}),
    ));
    let (mtx, mrx) = mpsc::channel(4096);
    let (ntx, nrx) = mpsc::channel(32);
    let symbol = c.symbol.to_ascii_lowercase();
    tokio::spawn(market::run(
        c.book_ws.replace("{symbol}", &symbol),
        Kind::Book,
        mtx.clone(),
    ));
    tokio::spawn(market::run(
        c.mark_ws.replace("{symbol}", &symbol),
        Kind::Mark,
        mtx.clone(),
    ));
    tokio::spawn(market::run_statistics(
        c.market_rest_url.clone(),
        c.symbol.to_ascii_uppercase(),
        mtx,
    ));
    tokio::spawn(news::run(c.news.clone(), c.symbol.clone(), ntx));
    let app = Router::new()
        .route("/", get(dashboard))
        .route("/api/status", get(status))
        .with_state(shared.clone());
    println!(
        "PAPER ONLY | http://{} | audit: {}",
        listener.local_addr()?,
        dir.display()
    );
    let server = async { axum::serve(listener, app).await.context("dashboard") };
    let experiment = tokio::select! {
        result = run_live(Engine::new(c, experiment, audit), shared, mrx, nrx, recorder) => result?,
        result = server => return result,
    };
    checkpoint::Checkpoint::save(&dir, configuration, experiment)?;
    println!("Checkpoint saved in {}", dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use market::{Book, Mark};
    use paper::{Entry, Plan, Side};

    #[test]
    fn clean_stop_restores_open_positions_without_filling_pending_entries() -> Result<()> {
        let configuration = include_str!("../config.toml").to_owned();
        let config = Config::parse(&configuration)?;
        let mut experiment = Experiment::new(&config);
        let plan = Plan {
            side: Side::Long,
            leverage: 1.,
            stop_bps: 25.,
            take_bps: 50.,
            notional: 100.,
            horizon_secs: config.horizon_secs,
        };
        let mut open = Trade::new(plan, 1000);
        open.entry = Some(Entry {
            price: 100.,
            qty: 1.,
            margin: 100.,
            fee: 0.05,
            opened_ms: 2000,
        });
        open.exit_request = Some(("stop".into(), 5000));
        open.funding = -0.75;
        experiment.portfolios[0].trade = Some(open);
        experiment.portfolios[0]
            .history
            .push_back((2000, config.start_balance));
        experiment.portfolios[1].trade = Some(Trade::new(plan, 3000));
        experiment.model.completed = 11;
        let now = 1_000_000;
        let quote = Quote {
            book: Book {
                bid: 100.,
                ask: 100.01,
                bid_qty: 10.,
                ask_qty: 10.,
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
        experiment.model.maybe_sample(
            analysis::Context {
                market: Some([Some(0.); 6]),
                economics: None,
            },
            quote,
            now,
            &config,
        );
        let pending_shadows = experiment.model.pending();
        assert!(pending_shadows > 0);

        let dir = std::env::temp_dir().join(format!(
            "hebel-checkpoint-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap(),
        ));
        let mut audit = audit::Audit::new(&dir)?;
        let checks = (|| -> Result<()> {
            experiment.suspend(&mut audit)?;
            checkpoint::Checkpoint::save(&dir, configuration.clone(), experiment)?;
            let (restored_text, config, mut restored) =
                Experiment::resume(checkpoint::Checkpoint::read(&dir)?)?;
            assert_eq!(restored_text, configuration);
            assert_eq!(restored.model.completed, 11);
            assert_eq!(restored.model.rejected, pending_shadows as u64);
            assert_eq!(restored.model.pending(), 0);
            assert!(restored.portfolios[1].trade.is_none());
            assert_eq!(restored.portfolios[0].history.len(), 1);
            let trade = restored.portfolios[0].trade.as_ref().unwrap();
            assert_eq!(trade.entry.unwrap().opened_ms, 2000);
            assert_eq!(trade.funding, -0.75);
            assert_eq!(trade.exit_request, Some(("stop".into(), 5000)));
            let now = 8000;
            let quote = Quote {
                book: Book {
                    bid: 99.,
                    ask: 99.01,
                    bid_qty: 10.,
                    ask_qty: 10.,
                    ts: now,
                    recv: now,
                },
                mark: Mark {
                    price: 99.,
                    rate: 0.01,
                    next: 10_000,
                    ts: now,
                    recv: now,
                },
            };
            restored.portfolios[0].advance(quote, now, &config, &mut audit)?;
            assert!(restored.portfolios[0].trade.is_none());
            assert_eq!(restored.portfolios[0].last_reason, "stop");
            assert_eq!(restored.portfolios[0].trades, 1);
            assert_eq!(restored.portfolios[0].funding, -0.75);
            assert!(restored.portfolios[0].balance < config.start_balance);
            Ok(())
        })();
        drop(audit);
        let cleanup = std::fs::remove_dir_all(&dir);
        checks?;
        cleanup?;
        Ok(())
    }
}
