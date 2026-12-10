//! Timed, recorded market-data collection with an offline replay check.
use crate::{
    exchange, live_ticker, read_config, replay, shutdown_signal, Event, Experiment, LiveRun,
    MarketEvent, Quote, RunSetup,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::Instant;

fn options(mut args: impl Iterator<Item = OsString>) -> Result<(Duration, PathBuf)> {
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
    let path = args
        .next()
        .map_or_else(|| PathBuf::from("config.toml"), PathBuf::from);
    ensure!(
        args.next().is_none(),
        "usage: --paper-test <seconds> [config.toml]"
    );
    Ok((duration, path))
}

pub async fn command(args: impl Iterator<Item = OsString>) -> Result<()> {
    let (duration, path) = options(args)?;
    let (configuration, config) = read_config(&path)?;
    let experiment = Experiment::new(&config);
    let setup = RunSetup {
        configuration,
        config,
        experiment,
        training: None,
        resumed_from: None,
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
        run.step(event)?;
        evidence.observe(run.engine.clock(), run.engine.fresh_quote());
    };
    let elapsed = started.elapsed();
    let snapshot = run.engine.snapshot();
    let directory = run.directory.clone();
    run.stop()
        .await
        .with_context(|| format!("save {}", directory.display()))?;
    let replayed = replay::report(&directory, None)?;
    let modes: Vec<_> = snapshot["evaluation"].as_array().context("missing model evaluations")?.iter()
        .map(|evaluation| {
            let mode = &evaluation["mode"];
            let assessment = snapshot["assessments"].as_array().and_then(|values|
                values.iter().find(|value| &value["mode"] == mode));
            json!({
                "mode": mode,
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
        .map(|p| {
            json!({"name": p["name"], "balance": p["balance"], "equity": p["equity"],
            "closed_trades": p["trades"], "fees": p["fees"], "liquidations": p["liquidations"],
            "last_reason": p["last_reason"]})
        })
        .collect();
    let completed = snapshot["calibration"]["completed"]
        .as_u64()
        .context("missing completed count")?;
    Ok(json!({
        "paper_only":true, "exchange":snapshot["exchange"], "symbol":snapshot["symbol"],
        "collection_status":evidence.status(completed), "stop_reason":stop_reason,
        "requested_seconds":duration.as_secs_f64(), "collection_elapsed_ms":elapsed.as_millis(),
        "recording_path":directory.join(replay::FILE), "checkpoint_path":directory.join("checkpoint.json"),
        "recorded_events":replayed["recording"]["events"], "market_events":evidence.market_events,
        "quote_events":evidence.quote_events, "first_fresh_ms":evidence.first_fresh_ms,
        "last_fresh_ms":evidence.last_fresh_ms, "last_fresh_quote":evidence.last_fresh_quote,
        "fresh_at_stop":snapshot["fresh"], "replay_matches":replayed["result"] == snapshot,
        "calibration":snapshot["calibration"], "paper_trials":snapshot["paper_trials"],
        "forecast_evidence":modes, "portfolios":portfolios,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use crate::{
        audit::Audit,
        checkpoint::Checkpoint,
        engine::Engine,
        market::{now_ms, Book, Candle, Mark},
    };
    use tokio::{
        sync::{mpsc, watch},
        task::JoinSet,
    };

    fn recorded_fixture() -> Result<(LiveRun, mpsc::Sender<MarketEvent>)> {
        let session = format!(
            "hebel-timed-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        );
        let directory = std::env::temp_dir().join(&session);
        let audit = Audit::new(&directory)?;
        let setup_config = include_str!("../config.toml").to_owned();
        let config = Config::parse(&setup_config)?;
        let experiment = Experiment::new(&config);
        let recorder = Some(replay::Recorder::open(&directory, &setup_config, None)?);
        let (market_tx, market_rx) = mpsc::channel(16);
        let (_, news_rx) = mpsc::channel(1);
        let (_, feed_health) = watch::channel(Vec::new());
        let run = LiveRun {
            engine: Engine::new(config, experiment, audit),
            setup_config,
            directory,
            session,
            feed_health,
            training: None,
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
            (Duration::from_secs(2), "config.toml".into())
        );
    }

    #[tokio::test]
    async fn collects_on_busy_feed_until_deadline_and_replays_before_suspension() -> Result<()> {
        let (mut run, tx) = recorded_fixture()?;
        let directory = run.directory.clone();
        let start = now_ms() - 70_000;
        // Record one completed and one pending window before timing the busy stream.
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
