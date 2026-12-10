//! Untrusted RSS data is processed in memory only. Only validated economic event features and provenance leave this module.
use crate::{
    config::NewsConfig,
    economics::{analyze, EconomicEvent, EmbeddingFilter, RecentEmbeddings, RelevantEmbedding},
    feeds::{self, is_current, Article, FeedHealth, StageTime},
    market::now_ms,
};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{sleep_until, Instant},
};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Box<NewsTiming>>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NewsTiming {
    pub discovered_ms: i64,
    pub embedded_ms: i64,
    pub analysis_started_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monotonic: Option<MonotonicNewsTiming>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MonotonicNewsTiming {
    pub embedded_after_discovery_ms: u64,
    pub analysis_started_after_discovery_ms: u64,
    pub received_after_discovery_ms: u64,
}

impl MonotonicNewsTiming {
    pub fn is_ordered(&self) -> bool {
        self.embedded_after_discovery_ms <= self.analysis_started_after_discovery_ms
            && self.analysis_started_after_discovery_ms <= self.received_after_discovery_ms
    }
}

impl NewsTiming {
    fn from_stages(
        discovered: StageTime,
        embedded: StageTime,
        analysis_started: StageTime,
        received: StageTime,
    ) -> Self {
        let elapsed_ms = |stage: StageTime| {
            let elapsed = stage.instant.duration_since(discovered.instant);
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        };
        Self {
            discovered_ms: discovered.utc_ms,
            embedded_ms: embedded.utc_ms,
            analysis_started_ms: analysis_started.utc_ms,
            monotonic: Some(MonotonicNewsTiming {
                embedded_after_discovery_ms: elapsed_ms(embedded),
                analysis_started_after_discovery_ms: elapsed_ms(analysis_started),
                received_after_discovery_ms: elapsed_ms(received),
            }),
        }
    }
}
#[derive(Debug)]
pub enum NewsEvent {
    Signal(Signal),
    Status(&'static str),
}
const ARTICLE_CAPACITY: usize = 256;
const EMBEDDED_CAPACITY: usize = 32;
const RETRY_DELAY: Duration = Duration::from_secs(10);

struct RetryQueue<T> {
    input: mpsc::Receiver<T>,
    retries: VecDeque<(Instant, T)>,
    limit: usize,
}

impl<T> RetryQueue<T> {
    fn new(input: mpsc::Receiver<T>, limit: usize) -> Self {
        Self {
            input,
            retries: VecDeque::new(),
            limit,
        }
    }

    fn retry(&mut self, item: T) {
        self.retries.push_back((Instant::now() + RETRY_DELAY, item));
    }

    async fn next(&mut self) -> Option<T> {
        let Some((due, _)) = self.retries.front() else {
            return self.input.recv().await;
        };
        let due = *due;
        if self.retries.len() < self.limit && due > Instant::now() {
            tokio::select! {
                item = self.input.recv() => {
                    if item.is_some() {
                        return item;
                    }
                }
                _ = sleep_until(due) => {}
            }
        }
        sleep_until(due).await;
        self.retries.pop_front().map(|(_, item)| item)
    }
}

struct EmbeddedArticle {
    article: Article,
    embedding: RelevantEmbedding,
    embedded: StageTime,
}

async fn filter_articles(
    client: &reqwest::Client,
    config: &NewsConfig,
    mut filter: EmbeddingFilter,
    max_age_ms: i64,
    input: mpsc::Receiver<Article>,
    out: mpsc::Sender<EmbeddedArticle>,
    status: &mpsc::Sender<NewsEvent>,
) {
    let mut queue = RetryQueue::new(input, ARTICLE_CAPACITY);
    while let Some(article) = queue.next().await {
        if !is_current(article.published_ms, now_ms(), max_age_ms) {
            continue;
        }
        match filter
            .screen(client, config, &article.title, &article.summary)
            .await
        {
            Ok(Some(embedding)) => {
                let embedded = StageTime::now();
                if is_current(article.published_ms, embedded.utc_ms, max_age_ms)
                    && out
                        .send(EmbeddedArticle {
                            article,
                            embedding,
                            embedded,
                        })
                        .await
                        .is_err()
                {
                    return;
                }
            }
            Ok(None) => {}
            Err(_) => {
                queue.retry(article);
                let _ = status.try_send(NewsEvent::Status("embedding request failed; will retry"));
            }
        }
    }
}

struct AnalysisBudget {
    starts: VecDeque<Instant>,
    limit: usize,
    window: Duration,
}

impl AnalysisBudget {
    async fn wait(&mut self) {
        while let Some(&first) = self.starts.front() {
            if first.elapsed() >= self.window {
                self.starts.pop_front();
            } else if self.starts.len() >= self.limit {
                sleep_until(first + self.window).await;
            } else {
                return;
            }
        }
    }
}

async fn analyze_articles(
    client: &reqwest::Client,
    config: &NewsConfig,
    max_age_ms: i64,
    input: mpsc::Receiver<EmbeddedArticle>,
    out: &mpsc::Sender<NewsEvent>,
) {
    let mut queue = RetryQueue::new(input, EMBEDDED_CAPACITY);
    let mut recent = RecentEmbeddings::default();
    let mut budget = AnalysisBudget {
        starts: VecDeque::new(),
        limit: config.max_items_per_poll,
        window: Duration::from_secs(config.poll_secs),
    };
    while let Some(job) = queue.next().await {
        let now = now_ms();
        if !is_current(job.article.published_ms, now, max_age_ms) {
            continue;
        }
        let Some(novelty) = recent.novelty(&job.embedding.vector, now) else {
            continue;
        };
        budget.wait().await;
        let analysis_started = StageTime::now();
        if !is_current(
            job.article.published_ms,
            analysis_started.utc_ms,
            max_age_ms,
        ) {
            continue;
        }
        budget.starts.push_back(analysis_started.instant);
        let event = match analyze(client, config, &job.article.title, &job.article.summary).await {
            Ok(event) => event,
            Err(_) => {
                queue.retry(job);
                let _ = out.try_send(NewsEvent::Status(
                    "Qwen request failed; will retry analysis",
                ));
                continue;
            }
        };
        let received = StageTime::now();
        if !is_current(job.article.published_ms, received.utc_ms, max_age_ms) {
            continue;
        }
        recent.record(job.embedding.vector, received.utc_ms);
        let signal = Signal {
            id: format!("{:016x}", job.article.id),
            source: job.article.source,
            published_ms: job.article.published_ms,
            received_ms: received.utc_ms,
            event,
            relevance: job.embedding.relevance,
            novelty,
            model: config.model.clone(),
            embedding_model: config.embedding_model.clone(),
            timing: Some(Box::new(NewsTiming::from_stages(
                job.article.discovered,
                job.embedded,
                analysis_started,
                received,
            ))),
        };
        if out.send(NewsEvent::Signal(signal)).await.is_err() {
            return;
        }
        let _ = out.try_send(NewsEvent::Status("local model ready"));
    }
}

pub async fn run(
    config: NewsConfig,
    symbol: String,
    out: mpsc::Sender<NewsEvent>,
    feed_health: watch::Sender<Vec<FeedHealth>>,
) {
    if !config.enabled {
        let _ = out.send(NewsEvent::Status("disabled")).await;
        return;
    }
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .user_agent(concat!(
            "SemanticLeverageEngine/",
            env!("CARGO_PKG_VERSION")
        ))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return;
    };
    let Ok(filter) = EmbeddingFilter::new(&config, &symbol) else {
        return;
    };
    let max_age_ms = config.max_age_secs.saturating_mul(1000);
    let (articles, raw) = mpsc::channel(ARTICLE_CAPACITY);
    let (relevant, screened) = mpsc::channel(EMBEDDED_CAPACITY);
    tokio::select! {
        _ = out.closed() => {}
        _ = async {
            tokio::join!(
                feeds::run(&client, &config.feeds, Duration::from_secs(config.poll_secs),
                    max_age_ms, config.include_recent_on_start, articles, feed_health),
                filter_articles(&client, &config, filter, max_age_ms, raw, relevant, &out),
                analyze_articles(&client, &config, max_age_ms, screened, &out),
            );
        } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_remain_ordered_when_utc_moves_backwards() {
        let origin = Instant::now();
        let stage = |utc_ms, elapsed_ms| StageTime {
            utc_ms,
            instant: origin + Duration::from_millis(elapsed_ms),
        };
        let timing = NewsTiming::from_stages(
            stage(10_000, 0),
            stage(9_000, 300),
            stage(8_000, 5_300),
            stage(7_000, 8_600),
        );
        assert!(timing.monotonic.as_ref().unwrap().is_ordered());
        assert_eq!(
            serde_json::to_value(timing).unwrap(),
            serde_json::json!({
                "discovered_ms": 10_000,
                "embedded_ms": 9_000,
                "analysis_started_ms": 8_000,
                "monotonic": {
                    "embedded_after_discovery_ms": 300,
                    "analysis_started_after_discovery_ms": 5_300,
                    "received_after_discovery_ms": 8_600,
                }
            })
        );
    }

    #[test]
    fn historical_timing_round_trips_without_inferred_durations() {
        let old = serde_json::json!({
            "discovered_ms": 10_000, "embedded_ms": 9_000, "analysis_started_ms": 8_000
        });
        let timing = serde_json::from_value::<NewsTiming>(old.clone()).unwrap();
        assert!(timing.monotonic.is_none());
        assert_eq!(serde_json::to_value(timing).unwrap(), old);
    }

    fn article(id: u64, published_ms: i64) -> Article {
        Article {
            id,
            published_ms,
            discovered: StageTime::now(),
            source: String::new(),
            title: String::new(),
            summary: String::new(),
        }
    }

    #[tokio::test]
    async fn pending_retry_does_not_block_new_articles() {
        let (tx, rx) = mpsc::channel(2);
        let mut queue = RetryQueue::new(rx, 2);
        queue.retry(article(1, 1000));
        tx.send(article(2, 2000)).await.unwrap();
        assert_eq!(queue.next().await.unwrap().id, 2);
        queue.retries[0].0 = Instant::now();
        assert_eq!(queue.next().await.unwrap().id, 1);
    }

    #[tokio::test]
    async fn analysis_budget_expires_old_attempts_and_keeps_recent_failures() {
        let now = Instant::now();
        let mut budget = AnalysisBudget {
            starts: VecDeque::from([now - Duration::from_secs(61), now]),
            limit: 2,
            window: Duration::from_secs(60),
        };
        budget.wait().await;
        assert_eq!(budget.starts, VecDeque::from([now]));
    }
}
