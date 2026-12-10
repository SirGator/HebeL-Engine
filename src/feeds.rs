use crate::{config::FeedConfig, market::now_ms};
use futures_util::{stream, StreamExt};
use reqwest::{
    header::{HeaderMap, HeaderValue, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED},
    Client, RequestBuilder, Response, StatusCode,
};
use serde::Serialize;
use std::{
    collections::{HashSet, VecDeque},
    future::Future,
    hash::{Hash, Hasher},
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    time::{interval, Instant, MissedTickBehavior},
};

const MAX_FEED_BYTES: usize = 8_000_000;
const MAX_CONCURRENT_FEEDS: usize = 4;
const MAX_SEEN: usize = 50_000;

#[derive(Clone, Copy)]
pub struct StageTime {
    pub utc_ms: i64,
    pub instant: Instant,
}

impl StageTime {
    pub fn now() -> Self {
        Self {
            utc_ms: now_ms(),
            instant: Instant::now(),
        }
    }
}

pub struct Article {
    pub id: u64,
    pub source: String,
    pub published_ms: i64,
    pub discovered: StageTime,
    pub title: String,
    pub summary: String,
}

pub fn is_current(published_ms: i64, now: i64, max_age_ms: i64) -> bool {
    published_ms >= now.saturating_sub(max_age_ms) && published_ms <= now.saturating_add(30_000)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum FeedStatus {
    #[default]
    Waiting,
    Ready,
    NotModified,
    RequestError,
    HttpError,
    InvalidFeed,
    TooLarge,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct FeedHealth {
    name: String,
    category: Option<String>,
    status: FeedStatus,
    http_status: Option<u16>,
    last_attempt_ms: Option<i64>,
    last_success_ms: Option<i64>,
    duration_ms: Option<u64>,
    consecutive_failures: u32,
    dated_entries: Option<usize>,
    queued_on_last_attempt: usize,
    deferred: bool,
}

#[derive(Clone, Default)]
struct Validators {
    etag: Option<HeaderValue>,
    last_modified: Option<HeaderValue>,
}

impl Validators {
    fn from_headers(headers: &HeaderMap) -> Self {
        Self {
            etag: headers.get(ETAG).cloned(),
            last_modified: headers.get(LAST_MODIFIED).cloned(),
        }
    }

    fn is_empty(&self) -> bool {
        self.etag.is_none() && self.last_modified.is_none()
    }

    fn apply(self, mut request: RequestBuilder) -> RequestBuilder {
        if let Some(etag) = self.etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        if let Some(last_modified) = self.last_modified {
            request = request.header(IF_MODIFIED_SINCE, last_modified);
        }
        request
    }
}

#[derive(Debug)]
enum FeedFailure {
    Request,
    Http(StatusCode),
    Invalid,
    TooLarge,
}

impl FeedFailure {
    fn health(&self) -> (FeedStatus, Option<u16>) {
        match self {
            Self::Request => (FeedStatus::RequestError, None),
            Self::Http(code) => (FeedStatus::HttpError, Some(code.as_u16())),
            Self::Invalid => (FeedStatus::InvalidFeed, Some(200)),
            Self::TooLarge => (FeedStatus::TooLarge, Some(200)),
        }
    }
}

enum Downloaded {
    Changed {
        articles: Vec<Article>,
        validators: Validators,
    },
    Unchanged,
}

type DownloadResult = Result<Downloaded, FeedFailure>;

fn append_feed_chunk(buffer: &mut Vec<u8>, chunk: &[u8]) -> Result<(), FeedFailure> {
    if chunk.len() > MAX_FEED_BYTES.saturating_sub(buffer.len()) {
        return Err(FeedFailure::TooLarge);
    }
    buffer.extend_from_slice(chunk);
    Ok(())
}

async fn read_feed(mut response: Response) -> Result<Vec<u8>, FeedFailure> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_FEED_BYTES as u64)
    {
        return Err(FeedFailure::TooLarge);
    }
    let mut buffer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| FeedFailure::Request)? {
        append_feed_chunk(&mut buffer, &chunk)?;
    }
    Ok(buffer)
}

fn article_id(url: &str, id: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    format!("{url}:{id}").hash(&mut hasher);
    hasher.finish()
}

async fn download(client: &Client, url: &str, validators: Validators) -> DownloadResult {
    let source = reqwest::Url::parse(url)
        .map_err(|_| FeedFailure::Request)?
        .host_str()
        .unwrap_or_default()
        .to_owned();
    let conditional = !validators.is_empty();
    let request = client.get(url).timeout(Duration::from_secs(12));
    let response = validators
        .apply(request)
        .send()
        .await
        .map_err(|_| FeedFailure::Request)?;
    match response.status() {
        StatusCode::NOT_MODIFIED if conditional => return Ok(Downloaded::Unchanged),
        StatusCode::OK => {}
        code => return Err(FeedFailure::Http(code)),
    }
    let validators = Validators::from_headers(response.headers());
    let body = read_feed(response).await?;
    let feed = feed_rs::parser::parse(body.as_slice()).map_err(|_| FeedFailure::Invalid)?;
    let discovered = StageTime::now();
    let articles = feed
        .entries
        .into_iter()
        .filter_map(|entry| {
            let published_ms = entry.published.or(entry.updated)?.timestamp_millis();
            Some(Article {
                id: article_id(url, &entry.id),
                source: source.clone(),
                published_ms,
                discovered,
                title: entry
                    .title
                    .as_ref()
                    .map_or("", |t| &t.content)
                    .chars()
                    .take(500)
                    .collect(),
                summary: entry
                    .summary
                    .as_ref()
                    .map_or("", |t| &t.content)
                    .chars()
                    .take(3000)
                    .collect(),
            })
        })
        .collect();
    Ok(Downloaded::Changed {
        articles,
        validators,
    })
}

#[derive(Default)]
struct SeenArticles {
    ids: HashSet<u64>,
    order: VecDeque<u64>,
}

impl SeenArticles {
    fn remember(&mut self, id: u64) {
        if self.ids.insert(id) {
            self.order.push_back(id);
            if self.order.len() > MAX_SEEN {
                if let Some(oldest) = self.order.pop_front() {
                    self.ids.remove(&oldest);
                }
            }
        }
    }
}

struct Source {
    health: FeedHealth,
    validators: Validators,
    skip_initial_entries: bool,
}

impl Source {
    fn new(feed: &FeedConfig, include_recent_on_start: bool) -> Self {
        let (name, category) = feed.descriptor();
        Self {
            health: FeedHealth {
                name,
                category,
                ..FeedHealth::default()
            },
            validators: Validators::default(),
            skip_initial_entries: !include_recent_on_start,
        }
    }

    fn record(
        &mut self,
        poll: Poll,
        seen: &mut SeenArticles,
        out: &mpsc::Sender<Article>,
        max_age_ms: i64,
        now: i64,
    ) {
        self.health.last_attempt_ms = Some(poll.started_ms);
        self.health.duration_ms = Some(poll.duration_ms);
        self.health.queued_on_last_attempt = 0;
        self.health.deferred = false;
        match poll.result {
            Ok(Downloaded::Changed {
                articles,
                validators,
            }) => {
                self.health.dated_entries = Some(articles.len());
                for article in articles {
                    let id = article.id;
                    if self.skip_initial_entries {
                        seen.remember(id);
                    } else if !seen.ids.contains(&id)
                        && is_current(article.published_ms, now, max_age_ms)
                    {
                        if out.try_send(article).is_err() {
                            self.health.deferred = true;
                            break;
                        }
                        self.health.queued_on_last_attempt += 1;
                        seen.remember(id);
                    }
                }
                self.skip_initial_entries = false;
                // Fetch the body again after backpressure so a 304 cannot hide unqueued entries.
                self.validators = if self.health.deferred {
                    Validators::default()
                } else {
                    validators
                };
                self.success(now, FeedStatus::Ready, 200);
            }
            Ok(Downloaded::Unchanged) => self.success(now, FeedStatus::NotModified, 304),
            Err(error) => {
                (self.health.status, self.health.http_status) = error.health();
                self.health.consecutive_failures =
                    self.health.consecutive_failures.saturating_add(1);
            }
        }
    }

    fn success(&mut self, now: i64, status: FeedStatus, code: u16) {
        self.health.status = status;
        self.health.http_status = Some(code);
        self.health.last_success_ms = Some(now);
        self.health.consecutive_failures = 0;
    }
}

struct Poll {
    started_ms: i64,
    duration_ms: u64,
    result: DownloadResult,
}

pub async fn run(
    client: &Client,
    feeds: &[FeedConfig],
    period: Duration,
    max_age_ms: i64,
    include_recent_on_start: bool,
    out: mpsc::Sender<Article>,
    health: watch::Sender<Vec<FeedHealth>>,
) {
    collect(
        feeds,
        period,
        max_age_ms,
        include_recent_on_start,
        out,
        health,
        |url, cache| async move { download(client, &url, cache).await },
    )
    .await;
}

async fn collect<F, Fut>(
    feeds: &[FeedConfig],
    period: Duration,
    max_age_ms: i64,
    include_recent_on_start: bool,
    out: mpsc::Sender<Article>,
    health: watch::Sender<Vec<FeedHealth>>,
    fetch: F,
) where
    F: Fn(String, Validators) -> Fut,
    Fut: Future<Output = DownloadResult>,
{
    let mut schedule = interval(period);
    schedule.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut sources: Vec<_> = feeds
        .iter()
        .map(|feed| Source::new(feed, include_recent_on_start))
        .collect();
    health.send_replace(sources.iter().map(|source| source.health.clone()).collect());
    let mut seen = SeenArticles::default();
    while !out.is_closed() {
        schedule.tick().await;
        let requests: Vec<_> = feeds
            .iter()
            .zip(&sources)
            .enumerate()
            .map(|(index, (feed, source))| {
                (index, feed.url().to_owned(), source.validators.clone())
            })
            .collect();
        let batches = stream::iter(requests)
            .map(|(index, url, validators)| {
                let started = Instant::now();
                let started_ms = now_ms();
                let request = fetch(url, validators);
                async move {
                    let result = request.await;
                    (
                        index,
                        Poll {
                            started_ms,
                            duration_ms: started.elapsed().as_millis() as u64,
                            result,
                        },
                    )
                }
            })
            .buffer_unordered(MAX_CONCURRENT_FEEDS);
        tokio::pin!(batches);
        while let Some((index, poll)) = batches.next().await {
            if out.is_closed() {
                return;
            }
            let source = &mut sources[index];
            source.record(poll, &mut seen, &out, max_age_ms, now_ms());
            health.send_modify(|current| current[index] = source.health.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn changed(articles: Vec<Article>) -> DownloadResult {
        Ok(Downloaded::Changed {
            articles,
            validators: Validators {
                etag: Some(HeaderValue::from_static("\"etag\"")),
                last_modified: Some(HeaderValue::from_static("Tue, 01 Dec 2026 10:00:00 GMT")),
            },
        })
    }

    fn poll(now: i64, result: DownloadResult) -> Poll {
        Poll {
            result,
            started_ms: now - 20,
            duration_ms: 20,
        }
    }

    #[test]
    fn feed_size_limit_applies_across_chunks() {
        let mut body = vec![0; MAX_FEED_BYTES - 2];
        append_feed_chunk(&mut body, &[1, 2]).unwrap();
        assert_eq!(body.len(), MAX_FEED_BYTES);
        assert!(matches!(
            append_feed_chunk(&mut body, &[3]),
            Err(FeedFailure::TooLarge)
        ));
        assert!(body.ends_with(&[1, 2]));
    }

    #[test]
    fn preserves_legacy_urls_and_sends_only_available_cache_validators() {
        let feed: FeedConfig =
            serde_json::from_str("\"https://example.test/events?token=private\"").unwrap();
        assert_eq!(feed.descriptor(), ("example.test".into(), None));
        let client = Client::new();
        let (_, validators) = match changed(Vec::new()).unwrap() {
            Downloaded::Changed {
                articles,
                validators,
            } => (articles, validators),
            Downloaded::Unchanged => unreachable!(),
        };
        let request = validators.apply(client.get(feed.url())).build().unwrap();
        assert_eq!(request.headers()[IF_NONE_MATCH], "\"etag\"");
        assert_eq!(
            request.headers()[IF_MODIFIED_SINCE],
            "Tue, 01 Dec 2026 10:00:00 GMT"
        );
        let unconditional = Validators::default()
            .apply(client.get(feed.url()))
            .build()
            .unwrap();
        assert!(!unconditional.headers().contains_key(IF_NONE_MATCH));
        assert!(!unconditional.headers().contains_key(IF_MODIFIED_SINCE));
    }

    #[test]
    fn initial_feed_can_queue_recent_entries_once_with_original_timestamps() {
        let feed = FeedConfig::Url("https://example.test/news".into());
        let mut source = Source::new(&feed, true);
        let (output, mut received) = mpsc::channel(4);
        let mut seen = SeenArticles::default();
        let now = 100_000;
        for offset in [0, 100] {
            let entries = vec![
                article(1, now - 1_001),
                article(2, now - 500),
                article(3, now + 60_000),
            ];
            source.record(
                poll(now + offset, changed(entries)),
                &mut seen,
                &output,
                1000,
                now + offset,
            );
        }
        let first = received.try_recv().unwrap();
        assert_eq!((first.id, first.published_ms), (2, now - 500));
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn keeps_unqueued_articles_visible_on_the_next_poll_and_resets_failures_on_304() {
        let (output, mut received) = mpsc::channel(1);
        let mut source = Source::new(&FeedConfig::Url("https://example.test".into()), false);
        let mut seen = SeenArticles::default();
        source.record(
            poll(1000, changed(vec![article(1, 1000)])),
            &mut seen,
            &output,
            900,
            1000,
        );
        assert!(received.try_recv().is_err());
        assert!(!source.validators.is_empty());

        source.record(
            poll(
                1001,
                changed(vec![article(1, 1000), article(2, 1001), article(3, 1001)]),
            ),
            &mut seen,
            &output,
            900,
            1001,
        );
        assert!(source.health.deferred);
        assert_eq!(source.health.queued_on_last_attempt, 1);
        assert!(source.validators.is_empty());
        assert_eq!(received.try_recv().unwrap().id, 2);

        source.record(
            poll(1002, changed(vec![article(2, 1001), article(3, 1001)])),
            &mut seen,
            &output,
            900,
            1002,
        );
        assert_eq!(received.try_recv().unwrap().id, 3);
        assert!(!source.health.deferred);
        assert!(!source.validators.is_empty());
        source.record(
            poll(1003, Err(FeedFailure::Http(StatusCode::TOO_MANY_REQUESTS))),
            &mut seen,
            &output,
            900,
            1003,
        );
        assert_eq!(source.health.consecutive_failures, 1);
        assert_eq!(source.health.http_status, Some(429));
        assert_eq!(source.health.last_success_ms, Some(1002));

        source.record(
            poll(1004, Ok(Downloaded::Unchanged)),
            &mut seen,
            &output,
            900,
            1004,
        );
        assert_eq!(source.health.status, FeedStatus::NotModified);
        assert_eq!(source.health.consecutive_failures, 0);
        assert_eq!(source.health.last_success_ms, Some(1004));
        assert_eq!(source.health.dated_entries, Some(2));
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_blocked_source_does_not_hide_another_sources_health() {
        let (out, _rx) = mpsc::channel(1);
        let (health, mut view) = watch::channel(Vec::new());
        let feeds = [
            FeedConfig::Url("slow".into()),
            FeedConfig::Url("fast".into()),
        ];
        let fetch = |url, _| async move {
            if url == "slow" {
                std::future::pending().await
            } else {
                changed(Vec::new())
            }
        };
        let collector = collect(
            &feeds,
            Duration::from_secs(60),
            1000,
            false,
            out,
            health,
            fetch,
        );
        let check = async {
            loop {
                view.changed().await.unwrap();
                let state = view.borrow_and_update();
                if state[1].status == FeedStatus::Ready {
                    assert_eq!(state[0].status, FeedStatus::Waiting);
                    break;
                }
            }
        };
        tokio::select! {
            _ = collector => panic!("collector stopped unexpectedly"),
            result = tokio::time::timeout(Duration::from_secs(2), check) => {
                result.expect("the first pending response blocked the other source");
            }
        }
    }

    #[tokio::test]
    async fn collector_keeps_its_schedule_if_downstream_stops_reading() {
        let calls = std::cell::Cell::new(0);
        let polled_again = tokio::sync::Notify::new();
        let (out, mut rx) = mpsc::channel(1);
        let (health, view) = watch::channel(Vec::new());
        let feeds = [FeedConfig::Url("source".into())];
        let fetch = |_, validators: Validators| {
            let (calls, polled_again) = (&calls, &polled_again);
            async move {
                let id = calls.get() + 1;
                calls.set(id);
                if id == 4 {
                    assert!(validators.is_empty());
                    polled_again.notify_one();
                }
                changed(vec![article(id, now_ms())])
            }
        };
        let collector = collect(
            &feeds,
            Duration::from_millis(10),
            1000,
            false,
            out,
            health,
            fetch,
        );
        tokio::select! {
            _ = collector => panic!("collector stopped unexpectedly"),
            result = tokio::time::timeout(Duration::from_secs(2), polled_again.notified()) => {
                result.expect("a full article queue stalled feed polling");
            }
        }
        assert_eq!(rx.try_recv().unwrap().id, 2);
        assert!(view.borrow()[0].deferred);
    }
}
