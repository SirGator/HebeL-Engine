mod analysis;
mod audit;
mod checkpoint;
mod config;
mod decision;
mod economics;
mod engine;
mod exchange;
mod feeds;
mod market;
mod model;
mod news;
mod paper;
mod paper_test;
mod replay;
mod research;

use analysis::Features;
use anyhow::{ensure, Context, Result};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::Html,
    routing::{get, post},
    Json, Router,
};
use config::{Config, Exchange};
use engine::{Engine, Event};
use market::{now_ms, Kind, MarketEvent, Quote};
use model::{Assessment, Choice, Mode, Model};
use news::NewsEvent;
use paper::{Outcome, Trade};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch, RwLock, Semaphore},
    task::JoinSet,
};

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

type Shared = Arc<RwLock<RunStatus>>;

struct RunStatus {
    snapshot: Value,
    feed_health: watch::Receiver<Vec<feeds::FeedHealth>>,
    training: Option<replay::TrainingInfo>,
    session: String,
}

struct SwitchRun {
    selection: exchange::Selection,
    reply: oneshot::Sender<Result<Value>>,
}

#[derive(Clone)]
struct DashboardState {
    engine: Shared,
    checks: Arc<Semaphore>,
    client: reqwest::Client,
    switches: mpsc::Sender<SwitchRun>,
    stale_ms: i64,
    port: u16,
    research: Arc<research::Research>,
}

async fn dashboard() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}

async fn styles() -> ([(header::HeaderName, &'static str); 1], &'static str) {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../web/dashboard.css"),
    )
}

async fn workspace_script() -> ([(header::HeaderName, &'static str); 1], &'static str) {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../web/workspace.js"),
    )
}

async fn status(State(state): State<DashboardState>) -> Json<Value> {
    let run = state.engine.read().await;
    let mut snapshot = run.snapshot.clone();
    snapshot["news_feeds"] = json!(&*run.feed_health.borrow());
    snapshot["warm_start"] = json!(run.training);
    snapshot["session"] = json!(run.session);
    Json(snapshot)
}

type ApiError = (StatusCode, Json<Value>);
type ApiResult = std::result::Result<Json<Value>, ApiError>;

fn api_error(status: StatusCode, message: impl ToString) -> ApiError {
    (status, Json(json!({ "error": message.to_string() })))
}

fn loopback_origin(headers: &HeaderMap, port: u16) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    origin
        .to_str()
        .ok()
        .and_then(|origin| reqwest::Url::parse(origin).ok())
        .is_some_and(|url| {
            url.scheme() == "http"
                && url.port_or_known_default() == Some(port)
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
        })
}

async fn check_selection(
    state: &DashboardState,
    headers: &HeaderMap,
    selection: exchange::Selection,
) -> std::result::Result<(exchange::Selection, Quote), ApiError> {
    if !loopback_origin(headers, state.port) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "Open the local dashboard to change the exchange.",
        ));
    }
    let selection = selection
        .normalize()
        .map_err(|error| api_error(StatusCode::BAD_REQUEST, error))?;
    let _permit = state.checks.try_acquire().map_err(|_| {
        api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "A connection check is already running.",
        )
    })?;
    let quote = exchange::check(&state.client, &selection, state.stale_ms).await.map_err(|error| {
        eprintln!("{:?} {} connection check: {error:#}", selection.exchange, selection.symbol);
        api_error(StatusCode::BAD_GATEWAY, "The exchange did not return fresh data for this USDT perpetual. Check the symbol and exchange availability.")
    })?;
    Ok((selection, quote))
}

async fn check_exchange(
    State(state): State<DashboardState>,
    headers: HeaderMap,
    Json(selection): Json<exchange::Selection>,
) -> ApiResult {
    let (selection, quote) = check_selection(&state, &headers, selection).await?;
    Ok(Json(
        json!({"exchange": selection.exchange, "symbol": selection.symbol, "quote": quote}),
    ))
}

async fn switch_exchange(
    State(state): State<DashboardState>,
    headers: HeaderMap,
    Json(selection): Json<exchange::Selection>,
) -> ApiResult {
    let (selection, _) = check_selection(&state, &headers, selection).await?;
    let (reply, result) = oneshot::channel();
    state
        .switches
        .try_send(SwitchRun { selection, reply })
        .map_err(|_| {
            api_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "The paper engine is busy or stopping.",
            )
        })?;
    match result.await {
        Ok(Ok(started)) => Ok(Json(started)),
        Ok(Err(error)) => {
            eprintln!("start paper run: {error:#}");
            Err(api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The paper run could not be saved or started. See the server log for details.",
            ))
        }
        Err(_) => Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The paper engine is stopping.",
        )),
    }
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

struct RunSetup {
    configuration: String,
    config: Config,
    experiment: Experiment,
    training: Option<replay::TrainingSeed>,
    resumed_from: Option<PathBuf>,
}

impl RunSetup {
    fn from_config(path: &Path) -> Result<Self> {
        let configuration =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let config =
            Config::parse(&configuration).with_context(|| format!("parse {}", path.display()))?;
        let experiment = Experiment::new(&config);
        Ok(Self {
            configuration,
            config,
            experiment,
            training: None,
            resumed_from: None,
        })
    }

    fn from_training(recording: &Path, start_ms: i64) -> Result<Self> {
        let (configuration, training) = replay::training_seed(recording)?;
        ensure!(
            training.info.through_ms < start_ms,
            "training recording ends at or after the live clock"
        );
        let config = Config::parse(&configuration).context("training recording configuration")?;
        let experiment = training.experiment(&config)?;
        Ok(Self {
            configuration,
            config,
            experiment,
            training: Some(training),
            resumed_from: None,
        })
    }
}

struct LiveRun {
    engine: Engine,
    setup_config: String,
    directory: PathBuf,
    session: String,
    feed_health: watch::Receiver<Vec<feeds::FeedHealth>>,
    training: Option<replay::TrainingInfo>,
    market_rx: mpsc::Receiver<MarketEvent>,
    news_rx: mpsc::Receiver<NewsEvent>,
    recorder: Option<replay::Recorder>,
    workers: JoinSet<()>,
}

impl LiveRun {
    fn new(
        root: &Path,
        sequence: u64,
        setup: RunSetup,
        record: bool,
        client: &reqwest::Client,
    ) -> Result<Self> {
        let RunSetup {
            configuration,
            config,
            experiment,
            training,
            resumed_from,
        } = setup;
        let session = format!(
            "{}-{}-{sequence}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S%.3fZ"),
            std::process::id()
        );
        let directory = root.join(&session);
        let mut audit = audit::Audit::new(&directory)?;
        std::fs::write(directory.join("config.toml"), &configuration)?;
        let recorder = record
            .then(|| replay::Recorder::open(&directory, &configuration, training.as_ref()))
            .transpose()?;
        let training = training.map(|seed| seed.info);
        audit.write(
            "session",
            &json!({
                "symbol": config.symbol,
                "exchange": config.exchange,
                "paper_only": true,
                "model_version": env!("CARGO_PKG_VERSION"),
                "recording": record,
                "resumed_from": resumed_from.as_ref().map(|run| run.to_string_lossy()),
                "warm_start": training,
            }),
        )?;

        let (market_tx, market_rx) = mpsc::channel(4096);
        let (news_tx, news_rx) = mpsc::channel(32);
        let (health_tx, feed_health) = watch::channel(Vec::new());
        let mut workers = JoinSet::new();
        let symbol = config.symbol.to_ascii_uppercase();
        match config.exchange {
            Exchange::Binance => {
                let stream_symbol = symbol.to_ascii_lowercase();
                workers.spawn(market::run(
                    config.book_ws.replace("{symbol}", &stream_symbol),
                    Kind::Book,
                    market_tx.clone(),
                ));
                workers.spawn(market::run(
                    config.mark_ws.replace("{symbol}", &stream_symbol),
                    Kind::Mark,
                    market_tx.clone(),
                ));
                workers.spawn(market::run_statistics(
                    config.market_rest_url.clone(),
                    symbol,
                    market_tx,
                ));
            }
            Exchange::Bybit => {
                workers.spawn(exchange::run_bybit_quotes(
                    client.clone(),
                    symbol.clone(),
                    config.stale_ms,
                    market_tx.clone(),
                ));
                workers.spawn(exchange::run_bybit_candles(
                    client.clone(),
                    symbol,
                    market_tx,
                ));
            }
        }
        workers.spawn(news::run(
            config.news.clone(),
            config.symbol.clone(),
            news_tx,
            health_tx,
        ));

        let engine = Engine::new(config, experiment, audit);
        Ok(Self {
            engine,
            setup_config: configuration,
            directory,
            session,
            feed_health,
            training,
            market_rx,
            news_rx,
            recorder,
            workers,
        })
    }

    fn dashboard_status(&self) -> RunStatus {
        RunStatus {
            snapshot: self.engine.snapshot(),
            feed_health: self.feed_health.clone(),
            training: self.training.clone(),
            session: self.session.clone(),
        }
    }

    fn step(&mut self, event: Event) -> Result<bool> {
        let now = now_ms().max(self.engine.clock());
        ensure!(
            self.training.as_ref().is_none_or(|t| t.through_ms < now),
            "evaluation starts before or at the end of training"
        );
        if let Some(recorder) = &mut self.recorder {
            recorder
                .event(now, &event)
                .context("record simulation input")?;
        }
        self.engine.step(now, event)
    }

    async fn next_event(&mut self, ticker: &mut tokio::time::Interval) -> Result<Event> {
        tokio::select! {
            event = self.market_rx.recv() => Ok(Event::Market(event.context("market workers terminated")?)),
            Some(event) = self.news_rx.recv() => Ok(Event::from(event)),
            _ = ticker.tick() => Ok(Event::Tick),
        }
    }

    async fn stop(mut self) -> Result<String> {
        self.workers.shutdown().await;
        let experiment = self.engine.suspend()?;
        if let Some(recorder) = self.recorder {
            recorder.finish()?.get_ref().sync_all()?;
        }
        checkpoint::Checkpoint::save(&self.directory, self.setup_config, experiment)?;
        eprintln!("Checkpoint saved in {}", self.directory.display());
        Ok(self.session)
    }
}

fn live_ticker() -> tokio::time::Interval {
    let mut ticker = tokio::time::interval(Duration::from_millis(250));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker
}

async fn run_live(
    mut run: LiveRun,
    shared: Shared,
    mut switches: mpsc::Receiver<SwitchRun>,
    template: Config,
    client: reqwest::Client,
) -> Result<()> {
    let mut ticker = live_ticker();
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    let mut sequence = 0;
    loop {
        let event = tokio::select! {
            result = &mut shutdown => {
                result.context("listen for shutdown signal")?;
                run.stop().await?;
                return Ok(());
            }
            request = switches.recv() => {
                let Some(SwitchRun { selection, reply }) = request else {
                    run.stop().await?;
                    return Ok(());
                };
                sequence += 1;
                let config = selection.apply(template.clone());
                let exchange = config.exchange;
                let symbol = config.symbol.clone();
                let next = toml::to_string(&config).map_err(anyhow::Error::from).and_then(|configuration| {
                    let experiment = Experiment::new(&config);
                    let setup = RunSetup { configuration, config, experiment, training: None, resumed_from: None };
                    let root = run.directory.parent().context("missing run directory parent")?;
                    LiveRun::new(root, sequence, setup, true, &client)
                });
                match next {
                    Ok(next) => {
                        let previous = std::mem::replace(&mut run, next);
                        let previous_session = match previous.stop().await {
                            Ok(session) => session,
                            Err(error) => {
                                let _ = reply.send(Err(anyhow::anyhow!("{error:#}")));
                                return Err(error).context("save previous paper run");
                            }
                        };
                        *shared.write().await = run.dashboard_status();
                        println!("New paper run in {}", run.directory.display());
                        let _ = reply.send(Ok(json!({
                            "session": run.session, "previous_session": previous_session, "exchange": exchange, "symbol": symbol
                        })));
                    }
                    Err(error) => { let _ = reply.send(Err(error)); }
                }
                continue;
            }
            event = run.next_event(&mut ticker) => event?,
        };
        if run.step(event)? {
            shared.write().await.snapshot = run.engine.snapshot();
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref().is_some_and(|arg| arg == "--paper-test") {
        return paper_test::command(args).await;
    }
    if first.as_deref().is_some_and(|arg| arg == "--replay") {
        let input = PathBuf::from(args.next().context("--replay requires a recording path")?);
        let training = match args.next() {
            Some(flag) if flag == "--train" => Some(PathBuf::from(
                args.next()
                    .context("--train requires a training recording path")?,
            )),
            Some(_) => anyhow::bail!(
                "usage: semantic-leverage-engine --replay <recording> [--train <recording>]"
            ),
            None => None,
        };
        ensure!(
            args.next().is_none(),
            "usage: semantic-leverage-engine --replay <recording> [--train <recording>]"
        );
        return replay::print_report(&input, training.as_deref());
    }
    let record = first.as_deref().is_some_and(|arg| arg == "--record");
    let config_or_resume = if record { args.next() } else { first };
    let (path, resumed_from, warm_from) = match config_or_resume {
        Some(flag) if flag == "--resume" => {
            let run = PathBuf::from(args.next().context("--resume requires a run directory")?);
            (run.join("config.toml"), Some(run), None)
        }
        Some(flag) if flag == "--warm-start" => {
            let recording = PathBuf::from(
                args.next()
                    .context("--warm-start requires a training recording")?,
            );
            (recording.clone(), None, Some(recording))
        }
        value => (
            value.map_or_else(|| PathBuf::from("config.toml"), PathBuf::from),
            None,
            None,
        ),
    };
    ensure!(
        args.next().is_none() && !(record && resumed_from.is_some()),
        "usage: semantic-leverage-engine [[--record] [config.toml | --warm-start <recording>] | --resume <run> | --replay <recording> | --paper-test <seconds> [config.toml | --warm-start <recording>]]"
    );
    let setup = if let Some(run) = resumed_from {
        let (configuration, config, experiment) =
            Experiment::resume(checkpoint::Checkpoint::read(&run)?)?;
        RunSetup {
            configuration,
            config,
            experiment,
            training: None,
            resumed_from: Some(run),
        }
    } else if let Some(recording) = &warm_from {
        RunSetup::from_training(recording, now_ms())?
    } else {
        RunSetup::from_config(&path)?
    };
    let c = setup.config.clone();
    let listener = tokio::net::TcpListener::bind(c.listen)
        .await
        .with_context(|| format!("bind dashboard to {}", c.listen))?;
    let local_address = listener.local_addr()?;
    let client = exchange::client()?;
    let run = LiveRun::new(Path::new("runs"), 0, setup, record, &client)?;
    let shared = Arc::new(RwLock::new(run.dashboard_status()));
    let (switches, requests) = mpsc::channel(1);
    let dashboard_state = DashboardState {
        engine: shared.clone(),
        checks: Arc::new(Semaphore::new(1)),
        client: client.clone(),
        switches,
        stale_ms: c.stale_ms,
        port: local_address.port(),
        research: Arc::new(research::Research::new(PathBuf::from("runs"))),
    };
    let app = Router::new()
        .route("/", get(dashboard))
        .route("/dashboard.css", get(styles))
        .route("/workspace.js", get(workspace_script))
        .route("/api/status", get(status))
        .route("/api/exchanges/check", post(check_exchange))
        .route("/api/exchanges/start", post(switch_exchange))
        .with_state(dashboard_state.clone())
        .merge(research::router(dashboard_state));
    println!(
        "PAPER ONLY | http://{local_address} | audit: {}",
        run.directory.display()
    );
    let server = async { axum::serve(listener, app).await.context("dashboard") };
    tokio::select! {
        result = run_live(run, shared, requests, c, client) => result,
        result = server => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use market::{Book, Mark};
    use paper::{Entry, Plan, Side};

    #[tokio::test]
    async fn switch_routes_new_experiment_to_its_own_checkpoint_and_recording() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "hebel-switch-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap(),
        ));
        let checks = async {
            let mut config = Config::parse(include_str!("../config.toml"))?;
            config.news.enabled = false;
            let configuration = toml::to_string(&config)?;
            let mut experiment = Experiment::new(&config);
            experiment.model.completed = 19;
            let setup = RunSetup {
                configuration,
                config: config.clone(),
                experiment,
                training: None,
                resumed_from: None,
            };
            let client = exchange::client()?;
            let first = LiveRun::new(&dir, 0, setup, true, &client)?;
            let first_session = first.session.clone();
            let shared = Arc::new(RwLock::new(first.dashboard_status()));
            let (send, receive) = mpsc::channel(1);
            let worker = tokio::spawn(run_live(first, shared.clone(), receive, config, client));
            let (reply, result) = oneshot::channel();
            send.send(SwitchRun {
                selection: exchange::Selection {
                    exchange: Exchange::Bybit,
                    symbol: "ETHUSDT".into(),
                },
                reply,
            })
            .await?;
            let swapped = result.await??;
            let second_session = swapped["session"].as_str().context("missing new session")?;
            assert_eq!(swapped["previous_session"], first_session);
            {
                let active = shared.read().await;
                assert_eq!(active.snapshot["exchange"], "bybit");
                assert_eq!(active.snapshot["symbol"], "ETHUSDT");
                assert_eq!(active.snapshot["calibration"]["completed"], 0);
            }
            drop(send);
            worker.await??;

            let (_, previous_config, previous) =
                Experiment::resume(checkpoint::Checkpoint::read(&dir.join(&first_session))?)?;
            let (_, next_config, next) =
                Experiment::resume(checkpoint::Checkpoint::read(&dir.join(second_session))?)?;
            assert_eq!(previous_config.exchange, Exchange::Binance);
            assert_eq!(previous.model.completed, 19);
            assert_eq!(next_config.exchange, Exchange::Bybit);
            assert_eq!(next_config.symbol, "ETHUSDT");
            assert_eq!(next.model.completed, 0);
            assert!(dir.join(&first_session).join("replay.jsonl").is_file());
            assert!(dir.join(second_session).join("replay.jsonl").is_file());
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = std::fs::remove_dir_all(&dir);
        checks?;
        cleanup?;
        Ok(())
    }

    #[test]
    fn exchange_actions_accept_the_local_dashboard_origin() {
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, "http://localhost:8091".parse().unwrap());
        assert!(loopback_origin(&headers, 8091));
        assert!(!loopback_origin(&headers, 8090));
        headers.insert(
            header::ORIGIN,
            "http://external.example:8091".parse().unwrap(),
        );
        assert!(!loopback_origin(&headers, 8091));
    }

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
                semantic: None,
                market_regime: None,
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
