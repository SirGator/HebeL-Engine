//! Timed, recorded market-data collection with an offline replay check.
use crate::{
    config::NewsConfig, exchange, live_ticker, news::Signal, now_ms, replay, shutdown_signal,
    Config, Event, LiveRun, MarketEvent, Quote, RunSetup,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

#[derive(Debug, PartialEq, Eq)]
enum Source {
    Config(PathBuf),
    Training(PathBuf),
}

fn options(mut args: impl Iterator<Item = OsString>) -> Result<(Duration, Source)> {
    let seconds = args
        .next()
        .context("--paper-test requires a duration in seconds")?;
    let seconds: u64 = seconds
        .to_str()
        .context("invalid duration")?
        .parse()
        .context("duration must be a positive whole number of seconds")?;
    ensure!(seconds > 0, "duration must be positive");
    let duration = Duration::from_secs(seconds);
    ensure!(
        Instant::now().checked_add(duration).is_some(),
        "duration exceeds the system clock range"
    );
    let source = match args.next() {
        Some(flag) if flag == "--warm-start" => Source::Training(PathBuf::from(
            args.next()
                .context("--warm-start requires a training recording")?,
        )),
        Some(path) => Source::Config(PathBuf::from(path)),
        None => Source::Config(PathBuf::from("config.toml")),
    };
    ensure!(
        args.next().is_none(),
        "usage: --paper-test <seconds> [config.toml | --warm-start <recording>]"
    );
    Ok((duration, source))
}

pub async fn command(args: impl Iterator<Item = OsString>) -> Result<()> {
    let (duration, source) = options(args)?;
    let setup = match source {
        Source::Config(path) => RunSetup::from_config(&path)?,
        Source::Training(path) => RunSetup::from_training(&path, now_ms())?,
    };
    let run = LiveRun::new(Path::new("runs"), 0, setup, true, &exchange::client()?)?;
    eprintln!("Paper test recording in {}", run.directory.display());
    let report = collect(run, duration).await?;
    let mut output = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    check_outcome(&report)
}

fn check_outcome(report: &Value) -> Result<()> {
    ensure!(
        report["replay_matches"] == true,
        "paper test replay failed to reproduce the live snapshot"
    );
    ensure!(
        report["stop_reason"] == "duration_elapsed",
        "paper test stopped early"
    );
    ensure!(
        report["collection_status"] == "observations_collected",
        "paper test collected insufficient market data"
    );
    Ok(())
}

#[derive(Default)]
struct Evidence {
    market_events: u64,
    quote_events: u64,
    first_fresh_ms: Option<i64>,
    last_fresh_ms: Option<i64>,
    last_fresh_quote: Option<Quote>,
}

#[derive(Default)]
struct NewsEvidence {
    extracted: u64,
    by_scope: BTreeMap<String, u64>,
    statuses: BTreeMap<String, u64>,
    configured_model_tags: u64,
    timed_with_configured_models: u64,
    monotonic_with_configured_models: u64,
    last_timed_signal: Option<Value>,
}

impl NewsEvidence {
    fn signal(&mut self, signal: &Signal, config: &NewsConfig) {
        self.extracted += 1;
        if signal.model != config.model || signal.embedding_model != config.embedding_model {
            return;
        }
        self.configured_model_tags += 1;
        if let Some(t) = &signal.timing {
            if t.monotonic.as_ref().is_some_and(|m| m.is_ordered()) {
                self.monotonic_with_configured_models += 1;
            }
            if !signal.source.trim().is_empty()
                && 0 < t.discovered_ms
                && t.discovered_ms <= t.embedded_ms
                && t.embedded_ms <= t.analysis_started_ms
                && t.analysis_started_ms <= signal.received_ms
            {
                self.timed_with_configured_models += 1;
                self.last_timed_signal = Some(json!({
                    "id":signal.id, "source":signal.source, "model":signal.model,
                    "embedding_model":signal.embedding_model, "published_ms":signal.published_ms,
                    "discovered_ms":t.discovered_ms, "embedded_ms":t.embedded_ms,
                    "analysis_started_ms":t.analysis_started_ms, "received_ms":signal.received_ms,
                }));
            }
        }
    }

    fn scope(&mut self, scope: &Value) {
        *self
            .by_scope
            .entry(scope.as_str().unwrap_or("unmatched").to_owned())
            .or_default() += 1;
    }
}

impl Evidence {
    fn observe(&mut self, clock: i64, quote: Option<Quote>) {
        if let Some(quote) = quote {
            self.first_fresh_ms.get_or_insert(clock);
            self.last_fresh_ms = Some(clock);
            self.last_fresh_quote = Some(quote);
        }
    }

    fn status(&self, completed: u64) -> &'static str {
        if self.last_fresh_quote.is_none() {
            "no_fresh_quotes"
        } else if completed == 0 {
            "no_completed_observations"
        } else {
            "observations_collected"
        }
    }
}

async fn collect(mut run: LiveRun, duration: Duration) -> Result<Value> {
    let initial = run.engine.snapshot();
    let news_config = Config::parse(&run.setup_config)?.news;
    let mut news = NewsEvidence::default();
    let mut evidence = Evidence::default();
    let mut ticker = live_ticker();
    let started = Instant::now();
    let deadline =
        tokio::time::sleep_until(started.checked_add(duration).context("invalid deadline")?);
    let shutdown = shutdown_signal();
    tokio::pin!(deadline, shutdown);
    let stop_reason = loop {
        let event = tokio::select! {
            biased;
            _ = &mut deadline => break "duration_elapsed",
            signal = &mut shutdown => {
                signal.context("listen for shutdown signal")?;
                break "signal";
            }
            result = run.next_event(&mut ticker) => match result {
                Ok(event) => event,
                Err(_) => break "market_workers_terminated",
            },
        };
        if let Event::Market(market) = &event {
            evidence.market_events += 1;
            if matches!(
                market,
                MarketEvent::Quote(_) | MarketEvent::Book(_) | MarketEvent::Mark(_)
            ) {
                evidence.quote_events += 1;
            }
        }
        let extracted = matches!(event, Event::Economic(_));
        match &event {
            Event::Economic(signal) => news.signal(signal, &news_config),
            Event::NewsStatus(status) => *news.statuses.entry(status.clone()).or_default() += 1,
            _ => {}
        }
        run.step(event)?;
        if extracted {
            // Use the exposure assigned by the engine before the next signal arrives.
            news.scope(&run.engine.snapshot()["last_signal_scope"]);
        }
        evidence.observe(run.engine.clock(), run.engine.fresh_quote());
    };
    let elapsed = started.elapsed();
    let snapshot = run.engine.snapshot();
    let feeds_at_stop = run.feed_health.borrow().clone();
    let directory = run.directory.clone();
    run.stop()
        .await
        .with_context(|| format!("save {}", directory.display()))?;
    let replayed = replay::report(&directory, None)?;
    let modes: Vec<_> = snapshot["evaluation"].as_array().context("missing model evaluations")?.iter()
        .enumerate().map(|(i, evaluation)| {
            let mode = &evaluation["mode"];
            let assessment = snapshot["assessments"].as_array().and_then(|values|
                values.iter().find(|value| &value["mode"] == mode));
            json!({
                "mode": mode,
                "initial_scored_windows": initial["evaluation"][i]["all"]["count"],
                "forecast_available_at_last_assessment": assessment.is_some_and(|a| !a["forecast"].is_null()),
                "scored_windows": evaluation["all"]["count"],
                "paired_scored_windows": evaluation["paired"]["count"],
                "vs_zero_drift": evaluation["vs_zero_drift"],
                "interval_comparison": evaluation["all"]["interval_comparison"],
                "last_decision_reason": assessment.map(|a| &a["reason"]),
                "effective_blocks": assessment.map(|a| &a["effective_blocks"]),
            })
        })
        .collect();
    let portfolios: Vec<_> = snapshot["portfolios"]
        .as_array()
        .context("missing paper portfolios")?
        .iter()
        .enumerate()
        .map(|(i, p)| {
            json!({"name": p["name"], "starting_balance": initial["portfolios"][i]["balance"],
            "balance": p["balance"], "equity": p["equity"],
            "closed_trades": p["trades"], "fees": p["fees"], "liquidations": p["liquidations"],
            "last_reason": p["last_reason"]})
        })
        .collect();
    let completed = snapshot["calibration"]["completed"]
        .as_u64()
        .context("missing completed count")?;
    let evaluations = snapshot["evaluation"]
        .as_array()
        .context("missing model evaluations")?;
    let paired: Vec<_> = evaluations
        .iter()
        .map(|e| json!({"mode":e["mode"], "scores":e["paired"]}))
        .collect();
    let semantic = evaluations
        .iter()
        .find(|e| e["mode"] == "Semantic")
        .context("missing semantic evaluation")?;
    let news_report = json!({
        "enabled":news_config.enabled, "configured_model":news_config.model,
        "configured_embedding_model":news_config.embedding_model,
        "extracted_signals":news.extracted, "signals_by_assigned_exposure":news.by_scope,
        "signals_with_configured_model_tags":news.configured_model_tags,
        "signals_with_configured_model_tags_and_ordered_timing":news.timed_with_configured_models,
        "signals_with_configured_model_tags_and_ordered_monotonic_timing":news.monotonic_with_configured_models,
        "last_signal_with_qualified_timing":news.last_timed_signal,
        "last_pipeline_status":snapshot["news_status"], "pipeline_status_events":news.statuses,
        "configured_feed_count":news_config.feeds.len(), "feeds_at_stop":feeds_at_stop,
        "retained_dominant_events_at_start":initial["calibration"]["semantic_events"],
        "retained_dominant_events_at_stop":snapshot["calibration"]["semantic_events"],
        "scored_semantic_forecasts":semantic["all"]["count"], "paired_evaluation":paired,
        "paired_zero_drift":snapshot["baseline_evaluation"]["paired"],
    });
    Ok(json!({
        "paper_only":true, "exchange":snapshot["exchange"], "symbol":snapshot["symbol"],
        "collection_status":evidence.status(completed), "stop_reason":stop_reason,
        "warm_start":replayed["warm_start"], "first_recorded_event_ms":replayed["recording"]["started_ms"],
        "initial_completed_observations":initial["calibration"]["completed"],
        "requested_seconds":duration.as_secs_f64(), "collection_elapsed_ms":elapsed.as_millis(),
        "recording_path":directory.join(replay::FILE), "checkpoint_path":directory.join("checkpoint.json"),
        "recorded_events":replayed["recording"]["events"], "market_events":evidence.market_events,
        "quote_events":evidence.quote_events, "first_fresh_ms":evidence.first_fresh_ms,
        "last_fresh_ms":evidence.last_fresh_ms, "last_fresh_quote":evidence.last_fresh_quote,
        "fresh_at_stop":snapshot["fresh"], "replay_matches":replayed["result"] == snapshot,
        "calibration":snapshot["calibration"], "paper_trials":snapshot["paper_trials"],
        "forecast_evidence":modes, "portfolios":portfolios,
        "news_evidence": news_report,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        audit::Audit,
        checkpoint::Checkpoint,
        engine::Engine,
        market::{now_ms, Book, Candle, Mark},
    };
    use crate::{Config, Experiment};
    use tokio::{
        sync::{mpsc, watch},
        task::JoinSet,
    };

    fn recorded_fixture() -> Result<(LiveRun, mpsc::Sender<MarketEvent>)> {
        let setup =
            RunSetup::from_config(&Path::new(env!("CARGO_MANIFEST_DIR")).join("config.toml"))?;
        recorded_fixture_with(setup)
    }

    fn recorded_fixture_with(setup: RunSetup) -> Result<(LiveRun, mpsc::Sender<MarketEvent>)> {
        let session = format!(
            "hebel-timed-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        );
        let directory = std::env::temp_dir().join(&session);
        let audit = Audit::new(&directory)?;
        let recorder = Some(replay::Recorder::open(
            &directory,
            &setup.configuration,
            setup.training.as_ref(),
        )?);
        let (market_tx, market_rx) = mpsc::channel(16);
        let (_, news_rx) = mpsc::channel(1);
        let (_, feed_health) = watch::channel(Vec::new());
        let run = LiveRun {
            engine: Engine::new(setup.config, setup.experiment, audit),
            setup_config: setup.configuration,
            directory,
            session,
            feed_health,
            training: setup.training.map(|seed| seed.info),
            market_rx,
            news_rx,
            recorder,
            workers: JoinSet::new(),
        };
        Ok((run, market_tx))
    }

    fn quote(at: i64) -> MarketEvent {
        MarketEvent::Quote(Quote {
            book: Book {
                bid: 100.,
                ask: 100.01,
                bid_qty: 500.,
                ask_qty: 500.,
                ts: at,
                recv: at,
            },
            mark: Mark {
                price: 100.,
                rate: 0.,
                next: 0,
                ts: at,
                recv: at,
            },
        })
    }

    #[test]
    fn duration_must_be_positive_and_fit_the_monotonic_clock() {
        let parse = |values: &[&str]| options(values.iter().map(OsString::from));
        assert!(parse(&[]).is_err());
        assert!(parse(&["0"]).is_err());
        assert!(parse(&["-2"]).is_err());
        assert!(parse(&["18446744073709551615"]).is_err());
        assert!(parse(&["2", "a.toml", "unexpected"]).is_err());
        assert_eq!(
            parse(&["2"]).unwrap(),
            (Duration::from_secs(2), Source::Config("config.toml".into()))
        );
        assert_eq!(
            parse(&["120", "--warm-start", "runs/TRAIN"]).unwrap(),
            (
                Duration::from_secs(120),
                Source::Training("runs/TRAIN".into())
            )
        );
        assert!(parse(&["120", "--warm-start"]).is_err());
        assert!(parse(&["120", "--warm-start", "runs/TRAIN", "other.toml"]).is_err());
    }

    fn record_quote_history(run: &mut LiveRun, start: i64) -> Result<()> {
        let candles = (0..40)
            .rev()
            .map(|offset| Candle {
                close_ms: start - 60_000 * offset,
                open: None,
                low: 99.,
                high: 101.,
                close: 100.,
                volume: 100.,
                quote_volume: 10_000.,
                taker_buy: Some(50.),
            })
            .collect();
        let event = Event::Market(MarketEvent::Candles(candles));
        run.recorder.as_mut().unwrap().event(start, &event)?;
        run.engine.step(start, event)?;
        for second in 1..=69 {
            let at = start + second * 1000;
            let event = Event::Market(quote(at));
            run.recorder.as_mut().unwrap().event(at, &event)?;
            run.engine.step(at, event)?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn report_distinguishes_extracted_news_from_semantic_forecasts() -> Result<()> {
        let (mut run, _market) = recorded_fixture()?;
        let directory = run.directory.clone();
        let config = Config::parse(&run.setup_config)?;
        let now = now_ms();
        let mut signal: Signal = serde_json::from_value(json!({
            "id":"a", "source":"fixture.example", "published_ms":now-8, "received_ms":now-1,
            "model":config.news.model, "embedding_model":config.news.embedding_model,
            "relevance":0.8, "novelty":0.9,
            "timing":{"discovered_ms":now-5,"embedded_ms":now-4,"analysis_started_ms":now-3},
            "event":{"event":"monetary_policy","affected_entity":"Bitcoin", "severity":0.8,
                "uncertainty":0.1, "expected_duration_hours":1.,
                "effects":{"customer_demand":"increase","production_capacity":"unknown",
                    "production_costs":"unknown","market_liquidity":"unknown",
                    "financing_costs":"unknown","available_supply":"unknown"}}
        }))?;
        let (tx, rx) = mpsc::channel(8);
        run.news_rx = rx;
        tx.send(crate::news::NewsEvent::Signal(signal.clone()))
            .await?;
        signal.id = "b".into();
        signal.event.affected_entity = "US economy".into();
        signal.timing.as_mut().unwrap().embedded_ms = now + 5;
        // A wall-clock reversal can coexist with a valid monotonic measurement.
        let monotonic = crate::news::MonotonicNewsTiming {
            embedded_after_discovery_ms: 2,
            analysis_started_after_discovery_ms: 2,
            received_after_discovery_ms: 7,
        };
        signal.timing.as_mut().unwrap().monotonic = Some(monotonic.clone());
        tx.send(crate::news::NewsEvent::Signal(signal.clone()))
            .await?;
        signal.id = "c".into();
        signal.event.affected_entity = "unrelated".into();
        signal.timing.as_mut().unwrap().monotonic = Some(crate::news::MonotonicNewsTiming {
            received_after_discovery_ms: 1,
            ..monotonic.clone()
        });
        tx.send(crate::news::NewsEvent::Signal(signal.clone()))
            .await?;
        signal.id = "d".into();
        signal.embedding_model.push_str("-other");
        signal.timing.as_mut().unwrap().monotonic = Some(monotonic);
        tx.send(crate::news::NewsEvent::Signal(signal.clone()))
            .await?;
        signal.id = "e".into();
        signal.embedding_model = config.news.embedding_model;
        signal.timing = None;
        tx.send(crate::news::NewsEvent::Signal(signal)).await?;
        tx.send(crate::news::NewsEvent::Status("local model ready"))
            .await?;
        let (_, feeds) = watch::channel(vec![crate::feeds::FeedHealth::default()]);
        run.feed_health = feeds;
        let report = collect(run, Duration::from_millis(100)).await?;
        let news = &report["news_evidence"];
        assert_eq!(report["replay_matches"], true);
        assert_eq!(news["enabled"], true);
        assert_eq!(news["extracted_signals"], 5);
        assert_eq!(news["signals_with_configured_model_tags"], 4);
        assert_eq!(
            news["signals_with_configured_model_tags_and_ordered_monotonic_timing"],
            1
        );
        assert_eq!(
            news["signals_by_assigned_exposure"],
            json!({"instrument":1,"macroeconomy":1,"unmatched":3})
        );
        assert_eq!(
            news["signals_with_configured_model_tags_and_ordered_timing"],
            1
        );
        assert_eq!(news["last_signal_with_qualified_timing"]["id"], "a");
        assert_eq!(news["pipeline_status_events"]["local model ready"], 1);
        assert_eq!(news["last_pipeline_status"], "local model ready");
        assert_eq!(news["feeds_at_stop"][0]["status"], "waiting");
        assert_eq!(news["retained_dominant_events_at_stop"], 0);
        assert_eq!(news["scored_semantic_forecasts"], 0);
        let paired = news["paired_evaluation"].as_array().unwrap();
        assert_eq!(paired.len(), 3);
        assert!(paired
            .iter()
            .all(|e| e["scores"]["count"] == 0 && e["scores"]["brier"].is_null()));
        assert_eq!(news["paired_zero_drift"]["count"], 0);
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[tokio::test]
    async fn collects_on_busy_feed_until_deadline_and_replays_before_suspension() -> Result<()> {
        let (mut run, tx) = recorded_fixture()?;
        let directory = run.directory.clone();
        // Record one completed and one pending window before timing the busy stream.
        record_quote_history(&mut run, now_ms() - 70_000)?;
        let feeder = tokio::spawn(async move { while tx.send(quote(now_ms())).await.is_ok() {} });
        let duration = Duration::from_millis(40);
        let report = tokio::time::timeout(Duration::from_secs(5), collect(run, duration)).await??;
        feeder.await?;
        assert_eq!(report["stop_reason"], "duration_elapsed");
        assert!(report["collection_elapsed_ms"].as_u64().unwrap() >= 40);
        assert!(report["quote_events"].as_u64().unwrap() > 0);
        assert!(report["last_fresh_quote"].is_object());
        assert_eq!(report["collection_status"], "observations_collected");
        assert_eq!(report["calibration"]["completed"], 1);
        check_outcome(&report)?;
        assert_eq!(report["replay_matches"], true);
        assert!(report["calibration"]["pending"].as_u64().unwrap() > 0);
        let (_, _, saved) = Experiment::resume(Checkpoint::read(&directory)?)?;
        assert_eq!(saved.model.pending(), 0);
        assert_eq!(saved.model.discarded, 1);
        assert_eq!(report["paper_trials"]["windows"], 1);
        assert_eq!(report["portfolios"].as_array().unwrap().len(), 3);
        assert!(report["forecast_evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["scored_windows"] == 0));
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[tokio::test]
    async fn warm_start_embeds_prior_paths_and_counts_only_new_forward_observations() -> Result<()>
    {
        let mut config = Config::parse(include_str!("../config.toml"))?;
        config.horizon_secs = 8;
        config.sample_interval_secs = 10;
        config.min_samples = 2;
        config.start_balance = 1234.5;
        let configuration = toml::to_string(&config)?;
        let setup = RunSetup {
            experiment: Experiment::new(&config),
            config,
            configuration: configuration.clone(),
            training: None,
            resumed_from: None,
        };
        let (mut source, _tx) = recorded_fixture_with(setup)?;
        let source_dir = source.directory.clone();
        record_quote_history(&mut source, now_ms() - 80_000)?;
        let through = source.engine.clock();
        let training_snapshot = source.engine.snapshot();
        assert!(
            training_snapshot["evaluation"][0]["all"]["count"]
                .as_u64()
                .unwrap()
                > 0
        );
        source.stop().await?;
        for start in [through - 1, through] {
            assert!(RunSetup::from_training(&source_dir, start)
                .err()
                .unwrap()
                .to_string()
                .contains("at or after"));
        }
        let forward = RunSetup::from_training(&source_dir, through + 1)?;
        assert_eq!(forward.configuration, configuration);
        let (run, tx) = recorded_fixture_with(forward)?;
        let directory = run.directory.clone();
        // Replay must remain self-contained after the original source disappears.
        std::fs::remove_dir_all(&source_dir)?;
        tx.send(quote(now_ms())).await?;
        let report = collect(run, Duration::from_millis(20)).await?;
        assert_eq!(report["replay_matches"], true);
        assert_eq!(report["collection_status"], "no_completed_observations");
        assert_eq!(
            report["warm_start"]["source_recording"],
            source_dir.to_str().unwrap()
        );
        assert_eq!(report["warm_start"]["through_ms"], through);
        assert_eq!(
            report["warm_start"]["paths"],
            training_snapshot["calibration"]["observations"]
        );
        assert_eq!(
            report["calibration"]["observations"],
            report["warm_start"]["paths"]
        );
        assert_eq!(report["initial_completed_observations"], 0);
        assert_eq!(report["calibration"]["completed"], 0);
        assert!(report["first_recorded_event_ms"].as_i64().unwrap() > through);
        assert!(report["forecast_evidence"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["initial_scored_windows"] == 0));
        assert!(report["portfolios"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["starting_balance"] == 1234.5
                && p["balance"] == 1234.5
                && p["closed_trades"] == 0));
        std::fs::remove_dir_all(directory)?;
        Ok(())
    }

    #[tokio::test]
    async fn replay_success_requires_market_evidence_to_pass_the_paper_test() -> Result<()> {
        for (age, expected) in [
            (120_000, "no_fresh_quotes"),
            (0, "no_completed_observations"),
        ] {
            let (run, tx) = recorded_fixture()?;
            let directory = run.directory.clone();
            tx.send(quote(now_ms() - age)).await?;
            let report = collect(run, Duration::from_millis(20)).await?;
            assert_eq!(report["quote_events"], 1);
            assert_eq!(report["last_fresh_quote"].is_object(), age == 0);
            assert_eq!(report["collection_status"], expected);
            assert_eq!(report["replay_matches"], true);
            assert!(check_outcome(&report).is_err());
            Checkpoint::read(&directory)?;
            std::fs::remove_dir_all(directory)?;
        }
        Ok(())
    }
}
