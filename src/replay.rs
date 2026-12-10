use crate::{
    audit::Audit,
    config::Config,
    engine::{Engine, Event},
    model::{Model, ModelCheckpoint},
    Experiment,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::Path,
};

pub const FILE: &str = "replay.jsonl";
const FORMAT: u32 = 1;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header<S> {
    format: u32,
    engine_version: String,
    configuration: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    training: Option<S>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TrainingInfo {
    source_recording: String,
    pub through_ms: i64,
    paths: usize,
    semantic_events: usize,
}

#[derive(Deserialize, Serialize)]
pub struct TrainingSeed {
    pub info: TrainingInfo,
    model: ModelCheckpoint,
}

impl TrainingSeed {
    pub fn experiment(&self, config: &Config) -> Result<Experiment> {
        let model = Model::resume(self.model.clone(), config)?.warm_start();
        ensure!(
            model.observations() > 0,
            "training recording contains no completed paths"
        );
        ensure!(
            self.info.through_ms > 0
                && model.observations() == self.info.paths
                && model.semantic_observations() == self.info.semantic_events,
            "inconsistent training seed"
        );
        let mut experiment = Experiment::new(config);
        experiment.model = model;
        Ok(experiment)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Frame<E> {
    Event { clock_ms: i64, event: E },
    End { events: u64 },
}

pub struct Recorder<W = BufWriter<File>> {
    writer: W,
    events: u64,
}

impl Recorder {
    pub fn open(dir: &Path, configuration: &str, training: Option<&TrainingSeed>) -> Result<Self> {
        let path = dir.join(FILE);
        let file = File::create_new(&path).with_context(|| format!("create {}", path.display()))?;
        Self::new(BufWriter::new(file), configuration, training)
    }
}

impl<W: Write> Recorder<W> {
    fn new(mut writer: W, configuration: &str, training: Option<&TrainingSeed>) -> Result<Self> {
        write_line(
            &mut writer,
            &Header {
                format: FORMAT,
                engine_version: env!("CARGO_PKG_VERSION").into(),
                configuration: configuration.into(),
                training,
            },
        )?;
        Ok(Self { writer, events: 0 })
    }

    pub fn event(&mut self, now: i64, event: &Event) -> Result<()> {
        write_line(
            &mut self.writer,
            &Frame::Event {
                clock_ms: now,
                event,
            },
        )?;
        self.events += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        write_line(
            &mut self.writer,
            &Frame::<&Event>::End {
                events: self.events,
            },
        )?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

fn write_line(writer: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *writer, value)?;
    writer.write_all(b"\n")?;
    Ok(())
}

fn open(path: &Path) -> Result<BufReader<File>> {
    let path = if path.is_dir() {
        path.join(FILE)
    } else {
        path.to_owned()
    };
    let file = File::open(&path).with_context(|| format!("open {}", path.display()))?;
    Ok(BufReader::new(file))
}

pub fn print_report(path: &Path, training: Option<&Path>) -> Result<()> {
    let report = report(path, training)?;
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    Ok(())
}

pub fn report(path: &Path, training: Option<&Path>) -> Result<Value> {
    let training = training.map(training_seed).transpose()?;
    replay(open(path)?, training).with_context(|| format!("replay {}", path.display()))
}

fn replay(input: impl BufRead, training: Option<(String, TrainingSeed)>) -> Result<Value> {
    let run = read_recording(input, training)?;
    Ok(json!({
        "recording": {"events": run.events, "started_ms": run.started_ms, "engine_version": run.engine_version},
        "evaluation_engine_version": env!("CARGO_PKG_VERSION"),
        "warm_start": run.training,
        "result": run.engine.snapshot(),
    }))
}

struct CompletedRecording {
    configuration: String,
    engine_version: String,
    training: Option<TrainingInfo>,
    events: u64,
    started_ms: Option<i64>,
    engine: Engine,
}

pub fn training_seed(path: &Path) -> Result<(String, TrainingSeed)> {
    let run = read_recording(open(path)?, None)
        .with_context(|| format!("read training recording {}", path.display()))?;
    let through_ms = run.engine.clock();
    ensure!(through_ms > 0, "training recording contains no events");
    let model = run.engine.into_model().warm_start();
    let paths = model.observations();
    ensure!(paths > 0, "training recording contains no completed paths");
    let info = TrainingInfo {
        source_recording: path.display().to_string(),
        through_ms,
        paths,
        semantic_events: model.semantic_observations(),
    };
    Ok((
        run.configuration,
        TrainingSeed {
            info,
            model: model.into_checkpoint(),
        },
    ))
}

fn read_recording(
    input: impl BufRead,
    training: Option<(String, TrainingSeed)>,
) -> Result<CompletedRecording> {
    let mut lines = input.lines();
    let header = lines.next().context("missing recording header")??;
    let header: Header<TrainingSeed> =
        serde_json::from_str(&header).context("read recording header")?;
    ensure!(
        header.format == FORMAT,
        "unsupported recording format {}",
        header.format
    );
    ensure!(
        header.engine_version == env!("CARGO_PKG_VERSION")
            || matches!(
                header.engine_version.as_str(),
                "0.2.0"
                    | "0.2.1"
                    | "0.3.0"
                    | "0.4.0"
                    | "0.4.1"
                    | "0.5.0-alpha.1"
                    | "0.5.0-alpha.2"
                    | "0.5.0-alpha.3"
                    | "0.5.0-alpha.4"
            ),
        "recorded by engine {}, its model version is incompatible with replay",
        header.engine_version
    );
    let config = Config::parse(&header.configuration).context("recorded configuration")?;
    let training = if let Some((configuration, seed)) = training {
        ensure!(
            header.training.is_none(),
            "evaluation recording already contains a training seed"
        );
        let mut training_config =
            Config::parse(&configuration).context("training recording configuration")?;
        training_config.listen = config.listen;
        ensure!(
            training_config == config,
            "training and evaluation configurations differ"
        );
        Some(seed)
    } else {
        header.training
    };
    let (experiment, training) = if let Some(seed) = training {
        let experiment = seed.experiment(&config)?;
        (experiment, Some(seed.info))
    } else {
        (Experiment::new(&config), None)
    };
    let mut engine = Engine::new(config, experiment, Audit::disabled());
    let mut events = 0;
    let mut started_ms = None;
    let mut lines = lines.enumerate();
    while let Some((index, line)) = lines.next() {
        let line = line?;
        let frame: Frame<Event> = serde_json::from_str(&line)
            .with_context(|| format!("invalid recording line {}", index + 2))?;
        match frame {
            Frame::Event { clock_ms, event } => {
                if started_ms.is_none() {
                    ensure!(
                        training
                            .as_ref()
                            .is_none_or(|info| info.through_ms < clock_ms),
                        "evaluation starts before or at the end of training"
                    );
                }
                engine
                    .step(clock_ms, event)
                    .with_context(|| format!("apply recording line {}", index + 2))?;
                started_ms.get_or_insert(clock_ms);
                events += 1;
            }
            Frame::End { events: expected } => {
                ensure!(expected == events, "recording footer count does not match");
                ensure!(
                    lines.next().is_none(),
                    "unexpected data after recording footer"
                );
                return Ok(CompletedRecording {
                    configuration: header.configuration,
                    engine_version: header.engine_version,
                    training,
                    started_ms,
                    events,
                    engine,
                });
            }
        }
    }
    bail!("recording has no completion footer; stop a recording normally before replay")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        economics::EventKind,
        market::{Book, Candle, Kind, Mark, MarketEvent},
        news::Signal,
    };

    const CONFIG: &str = include_str!("../config.toml");

    #[test]
    fn replay_matches_recorded_engine_through_training_trades_and_a_gap() -> Result<()> {
        let mut config = Config::parse(CONFIG)?;
        config.decision.max_liquidation_probability = 0.6;
        config.decision.notional_grid = vec![100.];
        config.leverage_grid = vec![1., 10.];
        config.stop_bps = vec![10.];
        config.take_bps = vec![20., 80.];
        let fixture_config = toml::to_string(&config)?;
        let experiment = Experiment::new(&config);
        let mut engine = Engine::new(config, experiment, Audit::disabled());
        let mut recorder = Recorder::new(Vec::new(), &fixture_config, None)?;
        let mut deliver = |now, event| -> Result<()> {
            recorder.event(now, &event)?;
            engine.step(now, event)?;
            Ok(())
        };

        let start = 2_401_000_i64;
        let price_at = |time| 100. + (time - start) as f64 * 0.00002;
        deliver(start, Event::NewsStatus("economic test fixture".into()))?;
        let signal: Signal = serde_json::from_value(json!({
            "id": "1", "source": "fixture",
            "published_ms": start, "received_ms": start,
            "relevance": 1.0, "novelty": 1.0, "model": "fixture", "embedding_model": "fixture",
            "event": {
                "event": "monetary_policy", "affected_entity": "Federal Reserve",
                "severity": 0.8, "uncertainty": 0.15, "expected_duration_hours": 72.0,
                "effects": {"customer_demand": "increase", "production_capacity": "unknown",
                    "production_costs": "unknown", "market_liquidity": "increase",
                    "financing_costs": "decrease", "available_supply": "unknown"}
            }
        }))?;
        for second in 0..6000 {
            let time = start + second * 1000;
            let price = price_at(time);
            if second % 65 == 0 {
                let mut next = signal.clone();
                next.id = format!("{:x}", second / 65 + 1);
                if second % 325 == 0 {
                    next.event.event = EventKind::Regulation;
                }
                next.published_ms = time;
                next.received_ms = time;
                deliver(time, Event::Economic(next))?;
            }

            if second % 60 == 0 {
                let latest_close = time - 1001;
                let candles = (0..40)
                    .rev()
                    .map(|offset| {
                        let close_ms = latest_close - offset * 60_000;
                        let close = price_at(close_ms);
                        Candle {
                            close_ms,
                            open: None,
                            high: close,
                            low: close - 1.2,
                            close,
                            volume: 100.,
                            quote_volume: close * 100.,
                            taker_buy: Some(60.),
                        }
                    })
                    .collect();
                deliver(time, Event::Market(MarketEvent::Candles(candles)))?;
            }
            if second == 117 {
                deliver(time, Event::Market(MarketEvent::Down(Kind::Book)))?;
                deliver(time + 500, Event::Tick)?;
                continue;
            }
            deliver(
                time,
                Event::Market(MarketEvent::Mark(Mark {
                    price,
                    rate: 0.,
                    next: 0,
                    ts: time,
                    recv: time,
                })),
            )?;
            deliver(
                time,
                Event::Market(MarketEvent::Book(Book {
                    bid: price - 0.005,
                    ask: price + 0.005,
                    bid_qty: 1_000.,
                    ask_qty: 1_000.,
                    ts: time,
                    recv: time,
                })),
            )?;
        }
        let expected = engine.snapshot();
        assert!(expected["calibration"]["completed"].as_u64().unwrap() >= 30);
        assert!(expected["calibration"]["discarded"].as_u64().unwrap() > 0);
        assert!(
            expected["evaluation"][2]["paired"]["count"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(expected["portfolios"][2]["trades"].as_u64().unwrap() > 0);
        let semantic_matches = &expected["assessments"][1]["matches"];
        assert!(semantic_matches["selected"].as_u64().unwrap() >= 30);
        assert_eq!(
            semantic_matches["selected"],
            semantic_matches["same_event_kind"]
        );
        assert!(
            expected["assessments"][0]["matches"]["same_regime"]
                .as_u64()
                .unwrap()
                > 0
        );
        let paired = &expected["evaluation"][2]["paired"];
        assert_eq!(
            expected["baseline_evaluation"]["paired"]["count"],
            paired["count"]
        );
        let comparison = &paired["interval_comparison"];
        assert!(comparison["count"].as_u64().unwrap() > 0);
        assert!(
            comparison["adjusted_coverage80"].as_f64().unwrap()
                > comparison["raw_coverage80"].as_f64().unwrap()
        );
        assert!(
            comparison["adjusted_interval_score_bps"].as_f64().unwrap()
                < comparison["raw_interval_score_bps"].as_f64().unwrap()
        );
        assert_eq!(
            expected["baseline_evaluation"]["paired"]["interval_comparison"]["count"],
            comparison["count"]
        );

        let capture = recorder.finish()?;
        let report = replay(io::Cursor::new(&capture), None)?;
        assert_eq!(report["result"], expected);
        assert_eq!(report, replay(io::Cursor::new(&capture), None)?);

        let path = std::env::temp_dir().join(format!(
            "hebel-training-{}-{}.jsonl",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap(),
        ));
        let mut file = File::create_new(&path)?;
        file.write_all(&capture)?;
        drop(file);
        let result = training_seed(&path);
        std::fs::remove_file(&path)?;
        let (configuration, seed) = result?;
        assert_eq!(configuration, fixture_config);
        assert_eq!(seed.info.through_ms, expected["timestamp_ms"]);
        assert_eq!(seed.info.paths, expected["calibration"]["observations"]);
        assert_eq!(
            seed.info.semantic_events,
            expected["calibration"]["semantic_events"]
        );

        let config = Config::parse(&configuration)?;
        let warmed = seed.experiment(&config)?;
        assert_eq!(warmed.model.pending(), 0);
        assert_eq!(warmed.model.completed, 0);
        assert_eq!(warmed.model.evaluation()[0].all.count, 0);
        assert!(warmed
            .portfolios
            .iter()
            .all(|p| p.balance == config.start_balance && p.trade.is_none()));
        for (start, should_succeed) in [
            (seed.info.through_ms + 1000, true),
            (seed.info.through_ms, false),
        ] {
            let mut recorder = Recorder::new(Vec::new(), &fixture_config, Some(&seed))?;
            recorder.event(start, &Event::Tick)?;
            let result = replay(io::Cursor::new(recorder.finish()?), None);
            if should_succeed {
                let report = result?;
                assert_eq!(report["warm_start"]["through_ms"], seed.info.through_ms);
                assert_eq!(
                    report["result"]["calibration"]["observations"],
                    seed.info.paths
                );
                assert_eq!(report["result"]["evaluation"][2]["paired"]["count"], 0);
            } else {
                assert!(result.unwrap_err().to_string().contains("end of training"));
            }
        }
        let mut evaluation = Recorder::new(Vec::new(), &fixture_config, None)?;
        let start = seed.info.through_ms + 1000;
        let close_ms = start - 1;
        let candles = (0..40)
            .rev()
            .map(|offset| {
                let time = close_ms - offset * 60_000;
                let close = price_at(time);
                Candle {
                    close_ms: time,
                    open: None,
                    high: close,
                    low: close - 1.2,
                    close,
                    volume: 100.,
                    quote_volume: close * 100.,
                    taker_buy: Some(60.),
                }
            })
            .collect();
        evaluation.event(start, &Event::Market(MarketEvent::Candles(candles)))?;
        let mut later_signal = signal;
        later_signal.id = "ffff".into();
        later_signal.published_ms = start;
        later_signal.received_ms = start;
        evaluation.event(start, &Event::Economic(later_signal))?;
        for second in 0..70 {
            let time = start + second * 1000;
            let price = price_at(time);
            evaluation.event(
                time,
                &Event::Market(MarketEvent::Mark(Mark {
                    price,
                    rate: 0.,
                    next: 0,
                    ts: time,
                    recv: time,
                })),
            )?;
            evaluation.event(
                time,
                &Event::Market(MarketEvent::Book(Book {
                    bid: price - 0.005,
                    ask: price + 0.005,
                    bid_qty: 1_000.,
                    ask_qty: 1_000.,
                    ts: time,
                    recv: time,
                })),
            )?;
        }
        let evaluation = evaluation.finish()?;
        let cold = replay(io::Cursor::new(&evaluation), None)?;
        assert_eq!(cold["result"]["evaluation"][0]["all"]["count"], 0);
        let incompatible = fixture_config.replace("BTCUSDT", "ETHUSDT");
        let bad_seed = TrainingSeed {
            info: seed.info.clone(),
            model: seed.model.clone(),
        };
        let rejected =
            replay(io::Cursor::new(&evaluation), Some((incompatible, bad_seed))).unwrap_err();
        assert!(rejected.to_string().contains("configurations differ"));
        let report = replay(io::Cursor::new(&evaluation), Some((configuration, seed)))?;
        assert_eq!(report["result"]["evaluation"][0]["all"]["count"], 1);
        assert_eq!(report["result"]["evaluation"][2]["paired"]["count"], 1);
        Ok(())
    }

    #[test]
    fn incomplete_or_misordered_recordings_are_rejected() -> Result<()> {
        let mut recorder = Recorder::new(Vec::new(), CONFIG, None)?;
        recorder.event(1000, &Event::Tick)?;
        assert!(replay(io::Cursor::new(&recorder.writer), None)
            .unwrap_err()
            .to_string()
            .contains("no completion footer"));
        recorder.event(999, &Event::Tick)?;
        let capture = recorder.finish()?;
        assert!(
            format!("{:#}", replay(io::Cursor::new(capture), None).unwrap_err())
                .contains("event clock moved backwards")
        );
        Ok(())
    }

    #[test]
    fn replay_preserves_recorded_versions_when_upgrading_the_forecast_model() -> Result<()> {
        for recorded_version in [
            "0.2.0",
            "0.5.0-alpha.1",
            "0.5.0-alpha.2",
            "0.5.0-alpha.3",
            "0.5.0-alpha.4",
        ] {
            let mut capture = Vec::new();
            write_line(
                &mut capture,
                &Header::<TrainingSeed> {
                    format: FORMAT,
                    engine_version: recorded_version.into(),
                    configuration: CONFIG.into(),
                    training: None,
                },
            )?;
            write_line(
                &mut capture,
                &Frame::Event {
                    clock_ms: 1000,
                    event: Event::Tick,
                },
            )?;
            write_line(&mut capture, &Frame::<Event>::End { events: 1 })?;
            let report = replay(io::Cursor::new(capture), None)?;
            assert_eq!(report["recording"]["engine_version"], recorded_version);
            assert_eq!(
                report["evaluation_engine_version"],
                env!("CARGO_PKG_VERSION")
            );
            assert_eq!(report["result"]["timestamp_ms"], 1000);
        }
        Ok(())
    }
}
