use crate::{
    config::{Config, Exchange},
    market,
    market::{now_ms, pos, Book, Candle, Interest, Kind, Mark, MarketEvent, Quote},
};
use anyhow::{ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize};
use tokio::{
    sync::mpsc,
    time::{self, Duration, MissedTickBehavior},
};

const BINANCE: &str = "https://fapi.binance.com";
const BYBIT: &str = "https://api.bybit.com";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub exchange: Exchange,
    pub symbol: String,
}

impl Selection {
    pub fn normalize(mut self) -> Result<Self> {
        self.symbol = self.symbol.trim().to_ascii_uppercase();
        ensure!(
            (5..=24).contains(&self.symbol.len())
                && self.symbol.ends_with("USDT")
                && self
                    .symbol
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
            "Use a USDT perpetual symbol such as BTCUSDT or ETHUSDT."
        );
        Ok(self)
    }

    pub fn apply(self, mut config: Config) -> Config {
        config.exchange = self.exchange;
        config.symbol = self.symbol;
        config.market_rest_url = match self.exchange {
            Exchange::Binance => BINANCE,
            Exchange::Bybit => BYBIT,
        }
        .into();
        config.book_ws = "wss://fstream.binance.com/public/ws/{symbol}@bookTicker".into();
        config.mark_ws = "wss://fstream.binance.com/market/ws/{symbol}@markPrice@1s".into();
        config
    }
}

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

async fn get<T: DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    query: &[(&str, &str)],
) -> Result<T> {
    Ok(client
        .get(url)
        .query(query)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

#[derive(Deserialize)]
struct BinanceInstruments {
    symbols: Vec<BinanceInstrument>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinanceInstrument {
    symbol: String,
    contract_type: String,
    quote_asset: String,
    margin_asset: String,
    status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinanceBook {
    symbol: String,
    bid_price: String,
    ask_price: String,
    bid_qty: String,
    ask_qty: String,
    time: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BinanceMark {
    symbol: String,
    mark_price: String,
    last_funding_rate: String,
    next_funding_time: i64,
    time: i64,
}

fn validated_quote(book: Book, mark: Mark, now: i64, stale_ms: i64) -> Result<Quote> {
    ensure!(book.bid <= book.ask, "crossed order book");
    ensure!(
        mark.rate.is_finite() && mark.next > 0,
        "invalid funding data"
    );
    let quote = Quote { book, mark };
    ensure!(quote.fresh(now, stale_ms), "stale market data");
    Ok(quote)
}

async fn check_binance(client: &reqwest::Client, symbol: &str, stale_ms: i64) -> Result<Quote> {
    let query = [("symbol", symbol)];
    let (instruments, book, mark): (BinanceInstruments, BinanceBook, BinanceMark) = tokio::try_join!(
        get(client, "https://fapi.binance.com/fapi/v1/exchangeInfo", &[]),
        get(
            client,
            "https://fapi.binance.com/fapi/v1/ticker/bookTicker",
            &query
        ),
        get(
            client,
            "https://fapi.binance.com/fapi/v1/premiumIndex",
            &query
        ),
    )?;
    ensure!(
        instruments.symbols.iter().any(|i| i.symbol == symbol
            && i.status == "TRADING"
            && i.contract_type == "PERPETUAL"
            && i.quote_asset == "USDT"
            && i.margin_asset == "USDT"),
        "instrument is not a trading USDT perpetual"
    );
    ensure!(
        book.symbol == symbol && mark.symbol == symbol,
        "wrong symbol"
    );
    let recv = now_ms();
    validated_quote(
        Book {
            bid: pos(&book.bid_price)?,
            ask: pos(&book.ask_price)?,
            bid_qty: pos(&book.bid_qty)?,
            ask_qty: pos(&book.ask_qty)?,
            ts: book.time,
            recv,
        },
        Mark {
            price: pos(&mark.mark_price)?,
            rate: mark.last_funding_rate.parse()?,
            next: mark.next_funding_time,
            ts: mark.time,
            recv,
        },
        recv,
        stale_ms,
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BybitResponse<T> {
    ret_code: i64,
    result: T,
    time: i64,
}

#[derive(Deserialize)]
struct BybitList<T> {
    category: String,
    list: Vec<T>,
    #[serde(default, rename = "nextPageCursor")]
    next_cursor: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BybitInstrument {
    symbol: String,
    contract_type: String,
    quote_coin: String,
    settle_coin: String,
    status: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BybitTicker {
    symbol: String,
    bid1_price: String,
    bid1_size: String,
    ask1_price: String,
    ask1_size: String,
    mark_price: String,
    funding_rate: String,
    next_funding_time: String,
    open_interest: Option<String>,
}

fn bybit_rows<T>(response: BybitResponse<BybitList<T>>) -> Result<(i64, Vec<T>)> {
    ensure!(
        response.ret_code == 0 && response.result.category == "linear",
        "invalid Bybit response"
    );
    Ok((response.time, response.result.list))
}

fn bybit_market(
    response: BybitResponse<BybitList<BybitTicker>>,
    symbol: &str,
    recv: i64,
    stale_ms: i64,
) -> Result<(Quote, Option<Interest>)> {
    let (ts, rows) = bybit_rows(response)?;
    let row = rows
        .into_iter()
        .find(|r| r.symbol == symbol)
        .context("ticker unavailable")?;
    let quote = validated_quote(
        Book {
            bid: pos(&row.bid1_price)?,
            ask: pos(&row.ask1_price)?,
            bid_qty: pos(&row.bid1_size)?,
            ask_qty: pos(&row.ask1_size)?,
            ts,
            recv,
        },
        Mark {
            price: pos(&row.mark_price)?,
            rate: row.funding_rate.parse()?,
            next: row.next_funding_time.parse()?,
            ts,
            recv,
        },
        recv,
        stale_ms,
    )?;
    let interest = row
        .open_interest
        .as_deref()
        .and_then(|quantity| pos(quantity).ok())
        .map(|quantity| Interest { quantity, ts });
    Ok((quote, interest))
}

async fn bybit_ticker(
    client: &reqwest::Client,
    symbol: &str,
    stale_ms: i64,
) -> Result<(Quote, Option<Interest>)> {
    let ticker = get(
        client,
        "https://api.bybit.com/v5/market/tickers",
        &[("category", "linear"), ("symbol", symbol)],
    )
    .await?;
    bybit_market(ticker, symbol, now_ms(), stale_ms)
}

pub async fn check(
    client: &reqwest::Client,
    selection: &Selection,
    stale_ms: i64,
) -> Result<Quote> {
    let symbol = selection.symbol.as_str();
    match selection.exchange {
        Exchange::Binance => check_binance(client, symbol, stale_ms).await,
        Exchange::Bybit => {
            let query = [("category", "linear"), ("symbol", symbol)];
            let (response, (quote, _)): (BybitResponse<BybitList<BybitInstrument>>, _) = tokio::try_join!(
                get(
                    client,
                    "https://api.bybit.com/v5/market/instruments-info",
                    &query
                ),
                bybit_ticker(client, symbol, stale_ms),
            )?;
            let (_, rows) = bybit_rows(response)?;
            ensure!(
                rows.iter().any(|i| i.symbol == symbol
                    && i.status == "Trading"
                    && i.contract_type == "LinearPerpetual"
                    && i.quote_coin == "USDT"
                    && i.settle_coin == "USDT"),
                "instrument is not a trading USDT perpetual"
            );
            Ok(quote)
        }
    }
}

#[derive(Deserialize)]
struct BybitKlines {
    category: String,
    symbol: String,
    list: Vec<[String; 7]>,
}

fn bybit_candles(response: BybitResponse<BybitKlines>, symbol: &str) -> Result<Vec<Candle>> {
    ensure!(
        response.ret_code == 0
            && response.result.category == "linear"
            && response.result.symbol == symbol,
        "invalid Bybit candle response"
    );
    let mut candles = Vec::new();
    for [start, open, high, low, close, volume, turnover] in response.result.list {
        let start_ms = start.parse::<i64>()?;
        let end_ms = start_ms
            .checked_add(60_000)
            .context("invalid candle time")?;
        ensure!(
            start_ms >= 0 && start_ms % 60_000 == 0,
            "invalid candle time"
        );
        if end_ms > response.time {
            continue;
        }
        let number = |value: &str| -> Result<f64> {
            let value = value.parse()?;
            ensure!((0. ..=1e18).contains(&value), "invalid candle field");
            Ok(value)
        };
        let candle = Candle {
            close_ms: end_ms - 1,
            open: Some(number(&open)?),
            high: number(&high)?,
            low: number(&low)?,
            close: number(&close)?,
            volume: number(&volume)?,
            quote_volume: number(&turnover)?,
            taker_buy: None,
        };
        ensure!(
            candle.low > 0.
                && (candle.low..=candle.high).contains(&candle.close)
                && candle
                    .open
                    .is_some_and(|open| (candle.low..=candle.high).contains(&open)),
            "inconsistent candle"
        );
        candles.push(candle);
    }
    candles.sort_unstable_by_key(|c| c.close_ms);
    candles.dedup_by_key(|c| c.close_ms);
    Ok(candles)
}

pub async fn run_bybit_quotes(
    client: reqwest::Client,
    symbol: String,
    stale_ms: i64,
    tx: mpsc::Sender<MarketEvent>,
) {
    let mut delay = Duration::from_secs(1);
    let mut last_interest_ms = 0;
    while !tx.is_closed() {
        match bybit_ticker(&client, &symbol, stale_ms).await {
            Ok((quote, interest)) => {
                if let Some(interest) = interest.filter(|i| i.ts - last_interest_ms >= 15_000) {
                    last_interest_ms = interest.ts;
                    if tx.send(MarketEvent::Interest(interest)).await.is_err() {
                        return;
                    }
                }
                if tx.send(MarketEvent::Quote(quote)).await.is_err() {
                    return;
                }
                delay = Duration::from_secs(1);
            }
            Err(_) => {
                if tx.send(MarketEvent::Down(Kind::Book)).await.is_err() {
                    return;
                }
                delay = (delay * 2).min(Duration::from_secs(30));
            }
        }
        time::sleep(delay).await;
    }
}

pub async fn candles(
    client: &reqwest::Client,
    exchange: Exchange,
    symbol: &str,
    limit: u16,
) -> Result<Vec<Candle>> {
    match exchange {
        Exchange::Binance => market::get_candles(client, BINANCE, symbol, limit).await,
        Exchange::Bybit => {
            let limit = limit.to_string();
            let response = get(
                client,
                "https://api.bybit.com/v5/market/kline",
                &[
                    ("category", "linear"),
                    ("symbol", symbol),
                    ("interval", "1"),
                    ("limit", &limit),
                ],
            )
            .await?;
            bybit_candles(response, symbol)
        }
    }
}

pub async fn instruments(client: &reqwest::Client, exchange: Exchange) -> Result<Vec<String>> {
    let mut symbols: Vec<String> = match exchange {
        Exchange::Binance => {
            let response: BinanceInstruments =
                get(client, "https://fapi.binance.com/fapi/v1/exchangeInfo", &[]).await?;
            response
                .symbols
                .into_iter()
                .filter(|i| {
                    i.status == "TRADING"
                        && i.contract_type == "PERPETUAL"
                        && i.quote_asset == "USDT"
                        && i.margin_asset == "USDT"
                })
                .map(|i| i.symbol)
                .collect()
        }
        Exchange::Bybit => {
            let mut cursor = String::new();
            let mut symbols = Vec::new();
            loop {
                let mut query = vec![
                    ("category", "linear"),
                    ("status", "Trading"),
                    ("limit", "1000"),
                ];
                if !cursor.is_empty() {
                    query.push(("cursor", &cursor));
                }
                let response: BybitResponse<BybitList<BybitInstrument>> = get(
                    client,
                    "https://api.bybit.com/v5/market/instruments-info",
                    &query,
                )
                .await?;
                let next = response.result.next_cursor.clone();
                let (_, rows) = bybit_rows(response)?;
                symbols.extend(
                    rows.into_iter()
                        .filter(|i| {
                            i.status == "Trading"
                                && i.contract_type == "LinearPerpetual"
                                && i.quote_coin == "USDT"
                                && i.settle_coin == "USDT"
                        })
                        .map(|i| i.symbol),
                );
                if next.is_empty() {
                    break;
                }
                ensure!(next != cursor, "market catalog cursor repeated");
                cursor = next;
            }
            symbols
        }
    };
    symbols.sort_unstable();
    symbols.dedup();
    Ok(symbols)
}

pub async fn run_bybit_candles(
    client: reqwest::Client,
    symbol: String,
    tx: mpsc::Sender<MarketEvent>,
) {
    let mut timer = time::interval(Duration::from_secs(15));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    while !tx.is_closed() {
        timer.tick().await;
        if let Ok(candles) = candles(&client, Exchange::Bybit, &symbol, 120).await {
            if tx.send(MarketEvent::Candles(candles)).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selection_uses_catalogued_sources_and_retains_risk_settings() -> Result<()> {
        let config = Config::parse(include_str!("../config.toml"))?;
        let selection = Selection {
            exchange: Exchange::Bybit,
            symbol: " ethusdt ".into(),
        }
        .normalize()?;
        let selected = selection.apply(config.clone());
        assert_eq!(selected.symbol, "ETHUSDT");
        assert_eq!(selected.exchange, Exchange::Bybit);
        assert_eq!(selected.market_rest_url, BYBIT);
        assert_eq!(selected.fee_bps, config.fee_bps);
        assert_eq!(selected.news, config.news);
        assert_eq!(Config::parse(&toml::to_string(&selected)?)?, selected);
        assert!(Selection {
            exchange: Exchange::Bybit,
            symbol: "127.0.0.1/USDT".into()
        }
        .normalize()
        .is_err());
        assert!(serde_json::from_value::<Selection>(
            json!({"exchange":"other","symbol":"BTCUSDT"})
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn bybit_market_preserves_book_funding_and_rejects_bad_snapshots() -> Result<()> {
        let fixture = json!({
            "retCode":0,"time":100000,"result":{"category":"linear","list":[{
                "symbol":"BTCUSDT","bid1Price":"100","ask1Price":"101","bid1Size":"1.4",
                "ask1Size":"2.2","markPrice":"100.5","fundingRate":"-0.0001",
                "nextFundingTime":"120000","openInterest":"213.47"
            }]}
        });
        let (quote, interest) = bybit_market(
            serde_json::from_value(fixture.clone())?,
            "BTCUSDT",
            100100,
            3500,
        )?;
        assert_eq!(quote.book.ask_qty, 2.2);
        assert_eq!(quote.mark.next, 120000);
        assert_eq!(quote.mark.rate, -0.0001);
        assert_eq!(interest.unwrap().quantity, 213.47);
        assert!(bybit_market(
            serde_json::from_value(fixture.clone())?,
            "ETHUSDT",
            100100,
            3500
        )
        .is_err());
        assert!(bybit_market(
            serde_json::from_value(fixture.clone())?,
            "BTCUSDT",
            110000,
            3500
        )
        .is_err());
        let mut crossed = fixture;
        crossed["result"]["list"][0]["bid1Price"] = json!("102");
        assert!(bybit_market(serde_json::from_value(crossed)?, "BTCUSDT", 100100, 3500).is_err());
        Ok(())
    }

    #[test]
    fn bybit_candles_keep_closed_bars_and_preserve_missing_trade_flow() -> Result<()> {
        let fixture = json!({
            "retCode":0,"time":120000,"result":{"category":"linear","symbol":"BTCUSDT","list":[
                ["120000","100","103","98","102","4","406"],
                ["60000","100","102","98","101","4","403"],
                ["0","100","102","98","100","4","400"]
            ]}
        });
        let candles = bybit_candles(serde_json::from_value(fixture)?, "BTCUSDT")?;
        assert_eq!(
            candles.iter().map(|c| c.close_ms).collect::<Vec<_>>(),
            [59999, 119999]
        );
        assert_eq!(candles[1].open, Some(100.));
        assert_eq!(candles[1].quote_volume, 403.);
        assert_eq!(candles[1].taker_buy, None);
        Ok(())
    }
}
