use anyhow::{anyhow, Result};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::{
    sync::mpsc,
    time::{sleep, timeout, Duration},
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Book {
    pub bid: f64,
    pub ask: f64,
    pub bid_qty: f64,
    pub ask_qty: f64,
    pub ts: i64,
    pub recv: i64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Mark {
    pub price: f64,
    pub rate: f64,
    pub next: i64,
    pub ts: i64,
    pub recv: i64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Candle {
    pub close_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<f64>,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub quote_volume: f64,
    pub taker_buy: Option<f64>,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Interest {
    pub quantity: f64,
    pub ts: i64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Kind {
    Book,
    Mark,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "market", content = "data", rename_all = "snake_case")]
pub enum MarketEvent {
    Book(Book),
    Mark(Mark),
    Quote(Quote),
    Down(Kind),
    Candles(Vec<Candle>),
    Interest(Interest),
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Quote {
    pub book: Book,
    pub mark: Mark,
}
impl Quote {
    pub fn mid(self) -> f64 {
        self.book.bid.midpoint(self.book.ask)
    }
    pub fn spread_bps(self) -> f64 {
        (self.book.ask - self.book.bid) / self.mid() * 10000.
    }
    pub fn fresh(self, now: i64, limit: i64) -> bool {
        [self.book.recv, self.mark.recv, self.book.ts, self.mark.ts]
            .iter()
            .all(|t| now.saturating_sub(*t) <= limit && t.saturating_sub(now) <= 2000)
    }
}
#[derive(Deserialize)]
struct RawBook {
    #[serde(rename = "b")]
    bid: String,
    #[serde(rename = "a")]
    ask: String,
    #[serde(rename = "B")]
    bq: String,
    #[serde(rename = "A")]
    aq: String,
    #[serde(rename = "E")]
    ts: i64,
}
#[derive(Deserialize)]
struct RawMark {
    #[serde(rename = "p")]
    price: String,
    #[serde(rename = "r")]
    rate: String,
    #[serde(rename = "T")]
    next: i64,
    #[serde(rename = "E")]
    ts: i64,
}
pub(crate) fn pos(s: &str) -> Result<f64> {
    let x: f64 = s.parse()?;
    if x.is_finite() && x > 0. {
        Ok(x)
    } else {
        Err(anyhow!("bad number"))
    }
}
fn parse(kind: Kind, s: &str) -> Result<MarketEvent> {
    match kind {
        Kind::Book => {
            let x: RawBook = serde_json::from_str(s)?;
            let b = Book {
                bid: pos(&x.bid)?,
                ask: pos(&x.ask)?,
                bid_qty: pos(&x.bq)?,
                ask_qty: pos(&x.aq)?,
                ts: x.ts,
                recv: now_ms(),
            };
            if b.ask < b.bid {
                return Err(anyhow!("crossed book"));
            }
            Ok(MarketEvent::Book(b))
        }
        Kind::Mark => {
            let x: RawMark = serde_json::from_str(s)?;
            let rate: f64 = x.rate.parse()?;
            if !rate.is_finite() {
                return Err(anyhow!("bad rate"));
            }
            Ok(MarketEvent::Mark(Mark {
                price: pos(&x.price)?,
                rate,
                next: x.next,
                ts: x.ts,
                recv: now_ms(),
            }))
        }
    }
}
async fn stream(url: &str, kind: Kind, tx: &mpsc::Sender<MarketEvent>) -> Result<()> {
    let (mut ws, _) = timeout(Duration::from_secs(15), connect_async(url)).await??;
    loop {
        let m = timeout(Duration::from_secs(20), ws.next())
            .await?
            .ok_or_else(|| anyhow!("stream ended"))??;
        match m {
            Message::Text(s) => {
                if let Ok(e) = parse(kind, &s) {
                    tx.send(e).await?;
                }
            }
            Message::Ping(p) => ws.send(Message::Pong(p)).await?,
            Message::Close(_) => return Ok(()),
            _ => {}
        }
    }
}
pub async fn run(url: String, kind: Kind, tx: mpsc::Sender<MarketEvent>) {
    let mut backoff = 1;
    loop {
        let started = now_ms();
        let _ = stream(&url, kind, &tx).await;
        if tx.send(MarketEvent::Down(kind)).await.is_err() {
            break;
        }
        eprintln!("{kind:?} disconnected; reconnecting");
        if now_ms() - started > 60_000 {
            backoff = 1;
        }
        sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(30);
    }
}

fn parse_candles(rows: Vec<Vec<Value>>, now: i64) -> Result<Vec<Candle>> {
    let mut candles = Vec::new();
    for row in rows {
        let close_ms = row
            .get(6)
            .and_then(Value::as_i64)
            .ok_or_else(|| anyhow!("invalid candle time"))?;
        if close_ms >= now {
            continue;
        }
        let number = |index: usize| -> Result<f64> {
            let value: f64 = row
                .get(index)
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("missing candle field"))?
                .parse()?;
            if !value.is_finite() || !(0. ..=1e18).contains(&value) {
                return Err(anyhow!("invalid candle field"));
            }
            Ok(value)
        };
        let taker_buy = number(9)?;
        let candle = Candle {
            close_ms,
            open: Some(number(1)?),
            high: number(2)?,
            low: number(3)?,
            close: number(4)?,
            volume: number(5)?,
            quote_volume: number(7)?,
            taker_buy: Some(taker_buy),
        };
        if !(candle.low > 0.
            && (candle.low..=candle.high).contains(&candle.close)
            && candle
                .open
                .is_some_and(|open| (candle.low..=candle.high).contains(&open))
            && taker_buy <= candle.volume)
        {
            return Err(anyhow!("inconsistent candle"));
        }
        candles.push(candle);
    }
    candles.sort_unstable_by_key(|c| c.close_ms);
    candles.dedup_by_key(|c| c.close_ms);
    Ok(candles)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInterest {
    open_interest: String,
    time: i64,
}

pub async fn get_candles(
    client: &reqwest::Client,
    base: &str,
    symbol: &str,
    limit: u16,
) -> Result<Vec<Candle>> {
    let limit = limit.to_string();
    let rows = client
        .get(format!("{base}/fapi/v1/klines"))
        .query(&[("symbol", symbol), ("interval", "1m"), ("limit", &limit)])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    parse_candles(rows, now_ms())
}

async fn get_interest(client: &reqwest::Client, base: &str, symbol: &str) -> Result<Interest> {
    let row: RawInterest = client
        .get(format!("{base}/fapi/v1/openInterest"))
        .query(&[("symbol", symbol)])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(Interest {
        quantity: pos(&row.open_interest)?,
        ts: row.time,
    })
}

pub async fn run_statistics(base: String, symbol: String, tx: mpsc::Sender<MarketEvent>) {
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return;
    };
    let base = base.trim_end_matches('/');
    while !tx.is_closed() {
        let (candles, interest) = tokio::join!(
            get_candles(&client, base, &symbol, 120),
            get_interest(&client, base, &symbol)
        );
        if let Ok(candles) = candles {
            if tx.send(MarketEvent::Candles(candles)).await.is_err() {
                return;
            }
        }
        if let Ok(interest) = interest {
            if tx.send(MarketEvent::Interest(interest)).await.is_err() {
                return;
            }
        }
        sleep(Duration::from_secs(15)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candle_parser_skips_open_bars_and_preserves_quote_volume() -> Result<()> {
        let row: Vec<Value> =
            serde_json::from_str(r#"[0,"100","102","98","101","4",59999,"403",9,"3","302","0"]"#)?;
        assert!(parse_candles(vec![row.clone()], 59_999)?.is_empty());
        let bars = parse_candles(vec![row], 60_000)?;
        assert_eq!(bars[0].quote_volume, 403.);
        assert_eq!(bars[0].taker_buy, Some(3.));
        Ok(())
    }
}
