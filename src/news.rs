//! Untrusted RSS data is processed in memory only. Only validated economic event features and provenance leave this module.
use crate::{
    config::NewsConfig,
    economics::{EconomicEvent, Extractor},
    market::now_ms,
};
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashSet, VecDeque},
    hash::{Hash, Hasher},
    time::Duration,
};
use tokio::{sync::mpsc, time::sleep};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Signal {
    pub id: String,
    pub source: String,
    pub published_ms: i64,
    pub received_ms: i64,
    pub event: EconomicEvent,
    pub relevance: f64,
    pub novelty: f64,
    pub model: String,
    pub embedding_model: String,
}
#[derive(Debug)]
pub enum NewsEvent {
    Signal(Signal),
    Status(&'static str),
}
fn hash(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}
fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}
const MAX_FEED_BYTES: usize = 8_000_000;
const MAX_PENDING: usize = 256;

struct Article {
    id: u64,
    source: String,
    published_ms: i64,
    title: String,
    summary: String,
}

fn append_feed_chunk(buffer: &mut Vec<u8>, chunk: &[u8]) -> Result<()> {
    if chunk.len() > MAX_FEED_BYTES.saturating_sub(buffer.len()) {
        bail!("RSS response exceeds size limit");
    }
    buffer.extend_from_slice(chunk);
    Ok(())
}

async fn read_feed(mut response: reqwest::Response) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_FEED_BYTES as u64)
    {
        bail!("RSS response exceeds size limit");
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        append_feed_chunk(&mut buffer, &chunk)?;
    }
    Ok(buffer)
}

fn is_current(published_ms: i64, now: i64, max_age_ms: i64) -> bool {
    published_ms >= now.saturating_sub(max_age_ms) && published_ms <= now.saturating_add(30_000)
}

#[derive(Default)]
struct PendingArticles {
    articles: VecDeque<Article>,
}

impl PendingArticles {
    fn enqueue(&mut self, article: Article) {
        if self.articles.len() < MAX_PENDING && !self.articles.iter().any(|a| a.id == article.id) {
            self.articles.push_back(article);
        }
    }

    fn expire(&mut self, now: i64, max_age_ms: i64) {
        self.articles
            .retain(|a| is_current(a.published_ms, now, max_age_ms));
    }

    fn take_next(&mut self) -> Option<Article> {
        self.articles.pop_front()
    }

    fn retry(&mut self, article: Article) {
        // The article just left the queue and no producer runs while extraction is in progress.
        self.articles.push_back(article);
    }
}

pub async fn run(c: NewsConfig, symbol: String, tx: mpsc::Sender<NewsEvent>) {
    if !c.enabled {
        let _ = tx.send(NewsEvent::Status("disabled")).await;
        return;
    }
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .user_agent(concat!(
            "SemanticLeverageEngine/",
            env!("CARGO_PKG_VERSION")
        ))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(_) => return,
    };
    let Ok(mut extractor) = Extractor::new(&c, &symbol) else {
        return;
    };
    let mut seen = HashSet::new();
    let mut seeded = HashSet::new();
    let mut pending = PendingArticles::default();
    let max_age_ms = c.max_age_secs.saturating_mul(1000);
    while !tx.is_closed() {
        pending.expire(now_ms(), max_age_ms);
        for url in &c.feeds {
            let response = match client
                .get(url)
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .and_then(|r| r.error_for_status())
            {
                Ok(r) => r,
                Err(_) => {
                    let _ = tx.send(NewsEvent::Status("RSS unavailable")).await;
                    continue;
                }
            };
            let feed = match read_feed(response).await.and_then(|body| {
                feed_rs::parser::parse(body.as_slice())
                    .map_err(|error| anyhow::anyhow!("{error:?}"))
            }) {
                Ok(feed) => feed,
                Err(_) => {
                    let _ = tx
                        .send(NewsEvent::Status("RSS download or parse failed"))
                        .await;
                    continue;
                }
            };
            let first = seeded.insert(url.clone());
            let source = reqwest::Url::parse(url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_default();
            for entry in feed.entries {
                let id = hash(&format!("{url}:{}", entry.id));
                if first {
                    seen.insert(id);
                    continue;
                }
                if seen.contains(&id) {
                    continue;
                }
                let Some(published) = entry.published.or(entry.updated) else {
                    seen.insert(id);
                    continue;
                };
                let published_ms = published.timestamp_millis();
                if !is_current(published_ms, now_ms(), max_age_ms) {
                    seen.insert(id);
                    continue;
                }
                pending.enqueue(Article {
                    id,
                    source: source.clone(),
                    published_ms,
                    title: clip(entry.title.as_ref().map_or("", |t| &t.content), 500),
                    summary: clip(entry.summary.as_ref().map_or("", |t| &t.content), 3000),
                });
            }
        }

        pending.expire(now_ms(), max_age_ms);
        let attempts = pending.articles.len().min(c.max_items_per_poll);
        for _ in 0..attempts {
            let Some(article) = pending.take_next() else {
                break;
            };
            if !is_current(article.published_ms, now_ms(), max_age_ms) {
                continue;
            }
            match extractor
                .extract(&client, &c, &article.title, &article.summary, now_ms())
                .await
            {
                Ok(Some(extraction)) => {
                    seen.insert(article.id);
                    let received_ms = now_ms();
                    if !is_current(article.published_ms, received_ms, max_age_ms) {
                        continue;
                    }
                    let signal = Signal {
                        id: format!("{:016x}", article.id),
                        source: article.source,
                        published_ms: article.published_ms,
                        received_ms,
                        event: extraction.event,
                        relevance: extraction.relevance,
                        novelty: extraction.novelty,
                        model: c.model.clone(),
                        embedding_model: c.embedding_model.clone(),
                    };
                    if tx.send(NewsEvent::Signal(signal)).await.is_err() {
                        return;
                    }
                    let _ = tx.send(NewsEvent::Status("local model ready")).await;
                }
                Ok(None) => {
                    seen.insert(article.id);
                    let _ = tx.send(NewsEvent::Status("embedding filter active")).await;
                }
                Err(_) => {
                    pending.retry(article);
                    let _ = tx
                        .send(NewsEvent::Status(
                            "local model unavailable/invalid response; will retry",
                        ))
                        .await;
                }
            }
        }
        // Bounded dedup memory. On reset, seed again rather than reinterpret old headlines.
        if seen.len() > 50_000 {
            seen.clear();
            seeded.clear();
        }
        sleep(Duration::from_secs(c.poll_secs)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn article(id: u64, published_ms: i64) -> Article {
        Article {
            id,
            published_ms,
            source: String::new(),
            title: String::new(),
            summary: String::new(),
        }
    }

    #[test]
    fn feed_size_limit_applies_across_chunks() {
        let mut body = vec![0; MAX_FEED_BYTES - 2];
        append_feed_chunk(&mut body, &[1, 2]).unwrap();
        assert_eq!(body.len(), MAX_FEED_BYTES);
        assert!(append_feed_chunk(&mut body, &[3]).is_err());
        assert!(body.ends_with(&[1, 2]));
    }

    #[test]
    fn failed_extraction_stays_queued_and_does_not_displace_other_articles() {
        let mut pending = PendingArticles::default();
        pending.enqueue(article(1, 1000));
        pending.enqueue(article(2, 2000));
        pending.enqueue(article(1, 1000));
        let failed = pending.take_next().unwrap();
        pending.retry(failed);
        assert_eq!(pending.take_next().unwrap().id, 2);
        assert_eq!(pending.take_next().unwrap().id, 1);
        assert!(pending.take_next().is_none());
    }

    #[test]
    fn queue_is_bounded_and_expires_old_articles() {
        let mut pending = PendingArticles::default();
        for id in 0..=MAX_PENDING {
            pending.enqueue(article(id as u64, 1000 + id as i64));
        }
        assert_eq!(pending.articles.len(), MAX_PENDING);
        pending.expire(2000, 900);
        assert_eq!(pending.take_next().unwrap().id, 100);
        pending.expire(3000, 900);
        assert!(pending.take_next().is_none());
    }
}
