use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::SocketAddr};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Exchange {
    #[default]
    Binance,
    Bybit,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub exchange: Exchange,
    pub symbol: String,
    pub book_ws: String,
    pub mark_ws: String,
    pub listen: SocketAddr,
    pub start_balance: f64,
    pub fee_bps: f64,
    pub slippage_bps: f64,
    pub maintenance_bps: f64,
    pub liquidation_fee_bps: f64,
    pub latency_ms: i64,
    pub stale_ms: i64,
    pub risk_fraction: f64,
    pub max_margin_fraction: f64,
    pub max_drawdown_fraction: f64,
    pub max_top_fraction: f64,
    pub max_spread_bps: f64,
    pub sample_notional: f64,
    pub horizon_secs: i64,
    pub sample_interval_secs: i64,
    pub min_samples: u64,
    pub min_edge_bps: f64,
    pub confidence_z: f64,
    #[serde(default = "default_semantic_weight")]
    pub semantic_weight: f64,
    pub stop_bps: Vec<f64>,
    pub take_bps: Vec<f64>,
    pub leverage_grid: Vec<f64>,
    pub trail_fraction: f64,
    #[serde(default = "default_market_rest")]
    pub market_rest_url: String,
    #[serde(default)]
    pub decision: DecisionConfig,
    pub news: NewsConfig,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DecisionConfig {
    pub block_windows: u32,
    pub min_effective_blocks: f64,
    pub family_alpha: f64,
    pub max_liquidation_probability: f64,
    pub max_cvar_fraction: f64,
    pub max_scenario_loss_fraction: f64,
    pub cost_stress_factor: f64,
    pub max_notional: f64,
    pub notional_grid: Vec<f64>,
    pub leverage_mode: LeverageMode,
    pub fixed_leverage: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LeverageMode {
    #[default]
    Adaptive,
    Fixed,
}

impl Default for DecisionConfig {
    fn default() -> Self {
        Self {
            block_windows: 2,
            min_effective_blocks: 12.,
            family_alpha: 0.05,
            max_liquidation_probability: 0.15,
            max_cvar_fraction: 0.01,
            max_scenario_loss_fraction: 0.02,
            cost_stress_factor: 1.5,
            max_notional: 500.,
            notional_grid: Vec::new(),
            leverage_mode: LeverageMode::Adaptive,
            fixed_leverage: 10.,
        }
    }
}

impl DecisionConfig {
    fn validate(&self) -> Result<()> {
        if !(1..=16).contains(&self.block_windows)
            || !(2. ..=crate::model::HISTORY_LIMIT as f64).contains(&self.min_effective_blocks)
            || !(0.01..=0.1).contains(&self.family_alpha)
            || !(0. ..=1.).contains(&self.max_liquidation_probability)
            || !(0. ..=1.).contains(&self.max_cvar_fraction)
            || !(self.max_cvar_fraction..=1.).contains(&self.max_scenario_loss_fraction)
            || !(1. ..=5.).contains(&self.cost_stress_factor)
            || !self.max_notional.is_finite()
            || self.max_notional < 5.
            || !(1. ..=200.).contains(&self.fixed_leverage)
            || self.notional_grid.len() > 8
            || self.notional_grid.iter().any(|n| !n.is_finite() || *n < 5.)
            || !self.notional_grid.windows(2).all(|pair| pair[0] < pair[1])
        {
            bail!("invalid paper decision settings");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NewsConfig {
    pub enabled: bool,
    pub feeds: Vec<FeedConfig>,
    pub poll_secs: u64,
    pub max_age_secs: i64,
    #[serde(default)]
    pub include_recent_on_start: bool,
    pub ollama_url: String,
    pub model: String,
    pub max_items_per_poll: usize,
    #[serde(default = "default_embedding_model")]
    pub embedding_model: String,
    #[serde(default = "default_embedding_similarity")]
    pub embedding_min_similarity: f64,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub exposures: BTreeMap<String, NewsExposure>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(untagged)]
pub enum FeedConfig {
    Url(String),
    Named(NamedFeed),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NamedFeed {
    pub url: String,
    pub name: String,
    #[serde(default)]
    pub category: Option<String>,
}

impl FeedConfig {
    pub fn url(&self) -> &str {
        match self {
            Self::Url(url) => url,
            Self::Named(feed) => &feed.url,
        }
    }

    pub fn descriptor(&self) -> (String, Option<String>) {
        match self {
            Self::Url(url) => (
                reqwest::Url::parse(url)
                    .ok()
                    .and_then(|value| value.host_str().map(str::to_owned))
                    .unwrap_or_else(|| "RSS source".into()),
                None,
            ),
            Self::Named(feed) => (feed.name.clone(), feed.category.clone()),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct NewsExposure {
    pub instrument: Vec<String>,
    pub related_market: Vec<String>,
    pub macroeconomy: Vec<String>,
}
fn default_market_rest() -> String {
    "https://fapi.binance.com".into()
}
fn default_semantic_weight() -> f64 {
    0.5
}
fn default_embedding_model() -> String {
    "qwen3-embedding:0.6b".into()
}
fn default_embedding_similarity() -> f64 {
    0.35
}
impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let c: Self = toml::from_str(text)?;
        c.validate()?;
        Ok(c)
    }
    fn validate(&self) -> Result<()> {
        self.decision.validate()?;
        let positive = [
            self.start_balance,
            self.max_spread_bps,
            self.sample_notional,
            self.confidence_z,
        ];
        let nonnegative = [
            self.fee_bps,
            self.slippage_bps,
            self.maintenance_bps,
            self.liquidation_fee_bps,
            self.min_edge_bps,
        ];
        if positive.iter().any(|x| !x.is_finite() || *x <= 0.)
            || nonnegative.iter().any(|x| !x.is_finite() || *x < 0.)
            || [self.fee_bps, self.slippage_bps, self.liquidation_fee_bps]
                .iter()
                .any(|cost| !(cost * self.decision.cost_stress_factor).is_finite())
        {
            bail!("invalid numeric config")
        }
        if [
            self.risk_fraction,
            self.max_margin_fraction,
            self.max_drawdown_fraction,
            self.max_top_fraction,
        ]
        .iter()
        .any(|x| !x.is_finite() || *x <= 0. || *x > 1.)
            || !(0. ..=1.).contains(&self.trail_fraction)
            || !(0. ..=1.).contains(&self.semantic_weight)
        {
            bail!("invalid fraction")
        }
        if self.latency_ms < 0
            || self.latency_ms > 10_000
            || self.stale_ms < 1000
            || self.horizon_secs < 5
            || self.horizon_secs > 3600
            || self.sample_interval_secs
                < self.horizon_secs + (2 * self.latency_ms + 999) / 1000 + 1
            || self.sample_interval_secs.checked_mul(1000).is_none()
            || !(2..=crate::model::HISTORY_LIMIT as u64).contains(&self.min_samples)
        {
            bail!("invalid timing/sample configuration")
        }
        if self.stop_bps.is_empty()
            || self.take_bps.is_empty()
            || self.leverage_grid.is_empty()
            || self
                .stop_bps
                .iter()
                .chain(&self.take_bps)
                .any(|x| !x.is_finite() || *x <= 0. || *x >= 10000.)
            || self
                .leverage_grid
                .iter()
                .any(|x| !x.is_finite() || *x < 1. || *x > 200.)
            || self.stop_bps.len() * self.take_bps.len() * self.leverage_grid.len() > 300
        {
            bail!("invalid search grid")
        }
        if crate::model::candidate_plans(self).count() > 1200 {
            bail!("paper decision grid exceeds 1200 plans");
        }
        if !self.symbol.chars().all(|c| c.is_ascii_alphanumeric())
            || self.symbol.is_empty()
            || !self.listen.ip().is_loopback()
        {
            bail!("invalid symbol or non-loopback dashboard")
        }
        let market_url = reqwest::Url::parse(&self.market_rest_url)?;
        if market_url.scheme() != "https"
            || market_url.host().is_none()
            || !market_url.username().is_empty()
            || market_url.password().is_some()
            || market_url.query().is_some()
            || market_url.fragment().is_some()
        {
            bail!("market_rest_url must be a public-data HTTPS base URL");
        }
        if self.news.enabled {
            let url = reqwest::Url::parse(&self.news.ollama_url)?;
            if url.scheme() != "http"
                || !matches!(
                    url.host_str(),
                    Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
                )
                || !url.username().is_empty()
                || url.password().is_some()
            {
                bail!("Ollama must be local HTTP loopback")
            }
            if self.news.poll_secs < 15
                || self.news.max_age_secs < 1
                || self.news.max_items_per_poll == 0
            {
                bail!("invalid news settings")
            }
            if self.news.embedding_model.trim().is_empty()
                || !(0. ..=1.).contains(&self.news.embedding_min_similarity)
                || self.news.topics.len() > 16
                || self
                    .news
                    .topics
                    .iter()
                    .any(|topic| topic.trim().is_empty() || topic.len() > 400)
            {
                bail!("invalid news embedding settings");
            }
            if self.news.exposures.iter().any(|(symbol, exposure)| {
                symbol.is_empty()
                    || !symbol
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                    || [
                        &exposure.instrument,
                        &exposure.related_market,
                        &exposure.macroeconomy,
                    ]
                    .into_iter()
                    .flatten()
                    .any(|name| !name.chars().any(char::is_alphanumeric))
            }) {
                bail!("invalid asset symbol or entity name in news.exposures");
            }
        }
        Ok(())
    }
}
