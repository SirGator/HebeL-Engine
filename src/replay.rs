use crate::{
    audit::Audit,
    config::Config,
    engine::{Engine, Event},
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

const FILE: &str = "replay.jsonl";
const FORMAT: u32 = 1;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Header {
    format: u32,
    engine_version: String,
    configuration: String,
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
    pub fn open(dir: &Path, configuration: &str) -> Result<Self> {
        let path = dir.join(FILE);
        let file = File::create_new(&path).with_context(|| format!("create {}", path.display()))?;
        Self::new(BufWriter::new(file), configuration)
    }
}

impl<W: Write> Recorder<W> {
    fn new(mut writer: W, configuration: &str) -> Result<Self> {
        write_line(
            &mut writer,
            &Header {
                format: FORMAT,
                engine_version: env!("CARGO_PKG_VERSION").into(),
                configuration: configuration.into(),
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

pub fn print_report(path: &Path) -> Result<()> {
    let path = if path.is_dir() {
        path.join(FILE)
    } else {
        path.to_owned()
    };
    let file = File::open(&path).with_context(|| format!("open {}", path.display()))?;
    let report =
        replay(BufReader::new(file)).with_context(|| format!("replay {}", path.display()))?;
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &report)?;
    writeln!(output)?;
    Ok(())
}

fn replay(input: impl BufRead) -> Result<Value> {
    let mut lines = input.lines();
    let header = lines.next().context("missing recording header")??;
    let header: Header = serde_json::from_str(&header).context("read recording header")?;
    ensure!(
        header.format == FORMAT,
        "unsupported recording format {}",
        header.format
    );
    ensure!(
        header.engine_version == env!("CARGO_PKG_VERSION")
            || matches!(header.engine_version.as_str(), "0.2.0" | "0.2.1"),
        "recorded by engine {}, its model version is incompatible with replay",
        header.engine_version
    );
    let config = Config::parse(&header.configuration).context("recorded configuration")?;
    let experiment = Experiment::new(&config);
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
                return Ok(json!({
                    "recording": {"events": events, "started_ms": started_ms, "engine_version": header.engine_version},
                    "evaluation_engine_version": env!("CARGO_PKG_VERSION"),
                    "result": engine.snapshot(),
                }));
            }
        }
    }
    bail!("recording has no completion footer; stop a recording normally before replay")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        market::{Book, Candle, Kind, Mark, MarketEvent},
        news::Signal,
    };

    const CONFIG: &str = include_str!("../config.toml");

    #[test]
    fn replay_matches_recorded_engine_through_training_trades_and_a_gap() -> Result<()> {
        let config = Config::parse(CONFIG)?;
        let experiment = Experiment::new(&config);
        let mut engine = Engine::new(config, experiment, Audit::disabled());
        let mut recorder = Recorder::new(Vec::new(), CONFIG)?;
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
                            high: close,
                            low: close - 1.2,
                            close,
                            volume: 100.,
                            quote_volume: close * 100.,
                            taker_buy: 60.,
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
        let report = replay(io::Cursor::new(&capture))?;
        assert_eq!(report["result"], expected);
        assert_eq!(report, replay(io::Cursor::new(&capture))?);
        Ok(())
    }

    #[test]
    fn incomplete_or_misordered_recordings_are_rejected() -> Result<()> {
        let mut recorder = Recorder::new(Vec::new(), CONFIG)?;
        recorder.event(1000, &Event::Tick)?;
        assert!(replay(io::Cursor::new(&recorder.writer))
            .unwrap_err()
            .to_string()
            .contains("no completion footer"));
        recorder.event(999, &Event::Tick)?;
        let capture = recorder.finish()?;
        assert!(
            format!("{:#}", replay(io::Cursor::new(capture)).unwrap_err())
                .contains("event clock moved backwards")
        );
        Ok(())
    }

    #[test]
    fn replay_preserves_the_original_version_when_evaluating_a_v020_recording() -> Result<()> {
        let mut capture = Vec::new();
        write_line(
            &mut capture,
            &Header {
                format: FORMAT,
                engine_version: "0.2.0".into(),
                configuration: CONFIG.into(),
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
        let report = replay(io::Cursor::new(capture))?;
        assert_eq!(report["recording"]["engine_version"], "0.2.0");
        assert_eq!(
            report["evaluation_engine_version"],
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(report["result"]["timestamp_ms"], 1000);
        Ok(())
    }
}
