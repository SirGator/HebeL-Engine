//! No exchange credentials or order submission. Simulated linear perpetual contracts only.
use crate::{config::Config, market::Quote};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
pub enum Side {
    Long,
    Short,
}
impl Side {
    pub fn sign(self) -> f64 {
        if self == Self::Long {
            1.
        } else {
            -1.
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub side: Side,
    pub leverage: f64,
    pub stop_bps: f64,
    pub take_bps: f64,
    pub notional: f64,
    pub horizon_secs: i64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Trade {
    pub plan: Plan,
    pub requested_ms: i64,
    pub entry: Option<Entry>,
    pub exit_request: Option<(String, i64)>,
    pub best_bps: f64,
    pub funding: f64,
    funding_next: i64,
    funding_rate: f64,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Entry {
    pub price: f64,
    pub qty: f64,
    pub margin: f64,
    pub fee: f64,
    pub opened_ms: i64,
}
#[derive(Clone, Debug, Serialize)]
pub struct Closed {
    pub plan: Plan,
    pub requested_ms: i64,
    pub opened_ms: i64,
    pub closed_ms: i64,
    pub entry: f64,
    pub exit: f64,
    pub qty: f64,
    pub margin: f64,
    pub gross: f64,
    pub fees: f64,
    pub funding: f64,
    pub net: f64,
    pub reason: String,
    pub depth_exceeded: bool,
}
#[derive(Clone, Debug)]
pub enum Outcome {
    Pending,
    Rejected(&'static str),
    Closed(Closed),
}
fn px(q: Quote, buy: bool, bps: f64) -> f64 {
    if buy {
        q.book.ask * (1. + bps / 10000.)
    } else {
        q.book.bid * (1. - bps / 10000.)
    }
}
impl Trade {
    pub fn new(plan: Plan, now: i64) -> Self {
        Self {
            plan,
            requested_ms: now,
            entry: None,
            exit_request: None,
            best_bps: 0.,
            funding: 0.,
            funding_next: 0,
            funding_rate: 0.,
        }
    }
    pub fn reset_funding_baseline(&mut self) {
        // A restart gap provides no funding observations. Keep funding already booked.
        self.funding_next = 0;
        self.funding_rate = 0.;
    }
    pub fn unrealized(&self, q: Quote, c: &Config) -> f64 {
        self.entry
            .map(|e| {
                let exit = px(q, self.plan.side == Side::Short, c.slippage_bps);
                self.plan.side.sign() * (exit - e.price) * e.qty
                    - e.fee
                    - exit * e.qty * c.fee_bps / 10000.
                    + self.funding
            })
            .unwrap_or(0.)
    }
    pub fn advance(&mut self, q: Quote, now: i64, c: &Config) -> Outcome {
        if self.entry.is_none() {
            if now - self.requested_ms > c.latency_ms + c.stale_ms {
                return Outcome::Rejected("entry expired");
            }
            if now < self.requested_ms + c.latency_ms
                || q.book.recv < self.requested_ms + c.latency_ms
            {
                return Outcome::Pending;
            }
            if q.spread_bps() > c.max_spread_bps {
                return Outcome::Rejected("spread");
            }
            let buy = self.plan.side == Side::Long;
            let price = px(q, buy, c.slippage_bps);
            let qty = self.plan.notional / price;
            let available = if buy { q.book.ask_qty } else { q.book.bid_qty };
            if qty > available * c.max_top_fraction {
                return Outcome::Rejected("insufficient displayed entry depth");
            }
            let fee = price * qty * c.fee_bps / 10000.;
            let margin = self.plan.notional / self.plan.leverage;
            self.entry = Some(Entry {
                price,
                qty,
                margin,
                fee,
                opened_ms: now,
            });
            self.funding_next = q.mark.next;
            self.funding_rate = q.mark.rate;
        }
        let e = self.entry.expect("entry initialized");
        let sign = self.plan.side.sign();
        // Funding is an approximation based on the last observed rate before the boundary.
        if self.funding_next > 0
            && q.mark.next > self.funding_next
            && q.mark.ts >= self.funding_next
        {
            self.funding -= sign * e.qty * q.mark.price * self.funding_rate;
        }
        self.funding_next = q.mark.next;
        self.funding_rate = q.mark.rate;
        let mark_pnl = sign * (q.mark.price - e.price) * e.qty;
        let maintenance = q.mark.price * e.qty * c.maintenance_bps / 10000.;
        let liq = e.margin - e.fee + self.funding + mark_pnl <= maintenance;
        let exit_buy = self.plan.side == Side::Short;
        let exit_base = px(q, exit_buy, c.slippage_bps);
        let excursion = sign * (exit_base / e.price - 1.) * 10000.;
        self.best_bps = self.best_bps.max(excursion);
        if !liq && self.exit_request.is_none() {
            let reason = if excursion <= -self.plan.stop_bps {
                Some("stop")
            } else if excursion >= self.plan.take_bps {
                Some("take")
            } else if c.trail_fraction > 0.
                && self.best_bps >= self.plan.stop_bps
                && excursion <= self.best_bps * c.trail_fraction
            {
                Some("trailing")
            } else if now - e.opened_ms >= self.plan.horizon_secs * 1000 {
                Some("time")
            } else {
                None
            };
            if let Some(r) = reason {
                self.exit_request = Some((r.to_string(), now + c.latency_ms));
            }
        }
        let reason = if liq {
            "liquidation".to_string()
        } else if let Some((r, ready)) = &self.exit_request {
            if now < *ready || q.book.recv < *ready {
                return Outcome::Pending;
            }
            r.clone()
        } else {
            return Outcome::Pending;
        };
        // Exit depth beyond top of book is unknown. Apply a disclosed extra impact penalty.
        // Never delay an exit solely because top-of-book depth is insufficient.
        let available = if exit_buy {
            q.book.ask_qty
        } else {
            q.book.bid_qty
        };
        let depth_exceeded = e.qty > available;
        let extra = if depth_exceeded {
            ((e.qty / available - 1.) * 10.).min(500.)
        } else {
            0.
        };
        let exit = px(q, exit_buy, c.slippage_bps + extra);
        let gross = sign * (exit - e.price) * e.qty;
        let fees = e.fee
            + exit * e.qty * (c.fee_bps + if liq { c.liquidation_fee_bps } else { 0. }) / 10000.;
        // Idealized isolated-margin negative balance protection, not an exchange rule.
        let net = (gross - fees + self.funding).max(-e.margin - e.fee);
        Outcome::Closed(Closed {
            plan: self.plan,
            requested_ms: self.requested_ms,
            opened_ms: e.opened_ms,
            closed_ms: now,
            entry: e.price,
            exit,
            qty: e.qty,
            margin: e.margin,
            gross,
            fees,
            funding: self.funding,
            net,
            reason,
            depth_exceeded,
        })
    }
}
