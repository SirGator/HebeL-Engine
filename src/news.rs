//! Untrusted RSS data is processed in memory only. Only validated economic event features and provenance leave this module.
use crate::{
    config::NewsConfig,
    economics::{analyze, EconomicEvent, EmbeddingFilter, RecentEmbeddings, RelevantEmbedding},
    feeds::{self, is_current, Article, FeedHealth},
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
    pub timing: Option<NewsTiming>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NewsTiming {
    pub discovered_ms: i64,
    pub embedded_ms: i64,
    pub analysis_started_ms: i64,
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
    embedded_ms: i64,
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
                let embedded_ms = now_ms();
                if is_current(article.published_ms, embedded_ms, max_age_ms)
                    && out
                        .send(EmbeddedArticle {
                            article,
                            embedding,
                            embedded_ms,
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
        let analysis_started_ms = now_ms();
        if !is_current(job.article.published_ms, analysis_started_ms, max_age_ms) {
            continue;
        }
        budget.starts.push_back(Instant::now());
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
        let received_ms = now_ms();
        if !is_current(job.article.published_ms, received_ms, max_age_ms) {
            continue;
        }
        recent.record(job.embedding.vector, received_ms);
        let signal = Signal {
            id: format!("{:016x}", job.article.id),
            source: job.article.source,
            published_ms: job.article.published_ms,
            received_ms,
            event,
            relevance: job.embedding.relevance,
            novelty,
            model: config.model.clone(),
            embedding_model: config.embedding_model.clone(),
            timing: Some(NewsTiming {
                discovered_ms: job.article.discovered_ms,
                embedded_ms: job.embedded_ms,
                analysis_started_ms,
            }),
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

    fn article(id: u64, published_ms: i64) -> Article {
        Article {
            id,
            published_ms,
            discovered_ms: published_ms,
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
