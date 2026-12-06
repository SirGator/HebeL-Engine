use crate::{
    api_error, checkpoint,
    config::{Config, Exchange},
    exchange, replay, ApiError, ApiResult, DashboardState,
};
use axum::{
    body::Body,
    extract::{Path as RoutePath, Query, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, File, Metadata},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};
use tokio::{
    io::AsyncReadExt,
    sync::{Mutex, Semaphore},
};

pub struct Research {
    root: PathBuf,
    catalog: Mutex<[Option<(Instant, Vec<String>)>; 2]>,
    replays: Semaphore,
}

impl Research {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            catalog: Mutex::new([None, None]),
            replays: Semaphore::new(1),
        }
    }
}

pub fn router(state: DashboardState) -> Router {
    Router::new()
        .route("/api/runs", get(runs))
        .route("/api/runs/:id", get(run))
        .route("/api/runs/:id/backtest", post(backtest))
        .route("/api/runs/:id/export/:format", get(export))
        .route("/api/market/candles", get(market_chart))
        .route("/api/market/symbols", get(market_symbols))
        .route_layer(middleware::from_fn_with_state(state.clone(), local_only))
        .with_state(state)
}

async fn local_only(
    State(state): State<DashboardState>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let authority = request
        .headers()
        .get(header::HOST)
        .and_then(|host| {
            host.to_str()
                .ok()?
                .parse::<axum::http::uri::Authority>()
                .ok()
        })
        .or_else(|| request.uri().authority().cloned());
    let local = authority.is_some_and(|host| {
        host.port_u16().unwrap_or(80) == state.port
            && matches!(
                host.host().to_ascii_lowercase().as_str(),
                "localhost" | "127.0.0.1" | "[::1]" | "::1"
            )
    });
    if !local || !crate::loopback_origin(request.headers(), state.port) {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "Open the local dashboard to access research data.",
        ));
    }
    Ok(next.run(request).await)
}

#[derive(Serialize)]
struct Run {
    id: String,
    symbol: String,
    exchange: Exchange,
    started_ms: u64,
    active: bool,
    checkpoint: bool,
    recording: bool,
    replay_ready: bool,
}

fn session_name(id: &str) -> bool {
    id.len() <= 96
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

fn session_dir(root: &Path, id: &str) -> Option<PathBuf> {
    if !session_name(id) {
        return None;
    }
    let dir = root.join(id);
    fs::symlink_metadata(&dir).ok()?.is_dir().then_some(dir)
}

fn artifact(dir: &Path, name: &str) -> Option<(PathBuf, Metadata)> {
    let path = dir.join(name);
    let meta = fs::symlink_metadata(&path).ok()?;
    meta.is_file().then_some((path, meta))
}

fn completed_recording(path: &Path, length: u64) -> bool {
    let check = || -> anyhow::Result<bool> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(length.saturating_sub(256)))?;
        let mut tail = Vec::new();
        file.take(256).read_to_end(&mut tail)?;
        let line = tail
            .strip_suffix(b"\n")
            .unwrap_or(&tail)
            .rsplit(|byte| *byte == b'\n')
            .next()
            .unwrap_or(&[]);
        let frame: Value = serde_json::from_slice(line)?;
        Ok(frame["type"] == "end" && frame["events"].is_u64())
    };
    check().unwrap_or(false)
}

fn list_runs(root: &Path, active_id: &str) -> std::io::Result<Vec<Run>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut runs = Vec::new();
    for entry in entries.flatten() {
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        let Some(dir) = session_dir(root, &id) else {
            continue;
        };
        let Some((path, metadata)) = artifact(&dir, "config.toml") else {
            continue;
        };
        let Ok(config) = fs::read_to_string(path)
            .map_err(anyhow::Error::from)
            .and_then(|text| Config::parse(&text))
        else {
            continue;
        };
        if artifact(&dir, "events.jsonl").is_none() {
            continue;
        }
        let started_ms = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |time| time.as_millis() as u64);
        let recording = artifact(&dir, replay::FILE);
        let active = id == active_id;
        runs.push(Run {
            id,
            symbol: config.symbol,
            exchange: config.exchange,
            started_ms,
            active,
            checkpoint: artifact(&dir, "checkpoint.json").is_some(),
            replay_ready: !active
                && recording
                    .as_ref()
                    .is_some_and(|(path, meta)| completed_recording(path, meta.len())),
            recording: recording.is_some(),
        });
    }
    runs.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then(b.started_ms.cmp(&a.started_ms))
            .then(b.id.cmp(&a.id))
    });
    Ok(runs)
}

fn not_found() -> ApiError {
    api_error(
        StatusCode::NOT_FOUND,
        "This paper run or file was not found.",
    )
}

fn server_error(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Research workspace: {error}");
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The dashboard could not read the run data.",
    )
}

async fn runs(State(state): State<DashboardState>) -> ApiResult {
    let active = state.engine.read().await.session.clone();
    let result = tokio::task::spawn_blocking(move || list_runs(&state.research.root, &active))
        .await
        .map_err(server_error)?
        .map_err(server_error)?;
    Ok(Json(json!(result)))
}

async fn snapshot(state: &DashboardState, id: String) -> Result<Value, ApiError> {
    {
        let active = state.engine.read().await;
        if active.session == id {
            let mut snapshot = active.snapshot.clone();
            snapshot["session"] = json!(id);
            snapshot["active"] = json!(true);
            return Ok(snapshot);
        }
    }
    let root = state.research.root.clone();
    tokio::task::spawn_blocking(move || {
        let dir = session_dir(&root, &id).ok_or_else(not_found)?;
        artifact(&dir, "checkpoint.json").ok_or_else(|| {
            api_error(
                StatusCode::NOT_FOUND,
                "This inactive run has no saved portfolio checkpoint.",
            )
        })?;
        let saved = checkpoint::Checkpoint::read(&dir).map_err(server_error)?;
        let config = Config::parse(&saved.configuration).map_err(server_error)?;
        Ok(json!({
            "session": id, "active": false, "paper_only": true, "unit": "USDT",
            "symbol": config.symbol, "exchange": config.exchange, "portfolios": saved.portfolios,
        }))
    })
    .await
    .map_err(server_error)?
}

async fn run(State(state): State<DashboardState>, RoutePath(id): RoutePath<String>) -> ApiResult {
    Ok(Json(snapshot(&state, id).await?))
}

async fn backtest(
    State(state): State<DashboardState>,
    RoutePath(id): RoutePath<String>,
) -> ApiResult {
    if state.engine.read().await.session == id {
        return Err(api_error(
            StatusCode::CONFLICT,
            "The run is active. Replay requires a finished recording.",
        ));
    }
    let research = state.research.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = research.replays.try_acquire().map_err(|_| {
            api_error(
                StatusCode::TOO_MANY_REQUESTS,
                "A backtest is already running.",
            )
        })?;
        let dir = session_dir(&research.root, &id).ok_or_else(not_found)?;
        let (path, meta) = artifact(&dir, replay::FILE).ok_or_else(not_found)?;
        if !completed_recording(&path, meta.len()) {
            return Err(api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The recording ended without a replay footer.",
            ));
        }
        let mut report = replay::report(&path, None).map_err(|error| {
            eprintln!("Replay {id}: {error:#}");
            api_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The recording is invalid or uses an incompatible engine version.",
            )
        })?;
        report["result"]["session"] = json!(id);
        report["result"]["active"] = json!(false);
        Ok::<_, ApiError>(report)
    })
    .await
    .map_err(server_error)??;
    Ok(Json(result))
}

fn equity_csv(snapshot: &Value) -> String {
    use std::fmt::Write as _;
    let mut csv = String::from("time_utc_ms,portfolio,equity_usdt\r\n");
    for portfolio in snapshot["portfolios"].as_array().into_iter().flatten() {
        let Some(label @ ("Technical" | "Semantic" | "Combined")) = portfolio["name"].as_str()
        else {
            continue;
        };
        for tuple in portfolio["history"].as_array().into_iter().flatten() {
            if let (Some(timestamp), Some(equity)) = (tuple[0].as_i64(), tuple[1].as_f64()) {
                let _ = write!(csv, "{timestamp},{label},{equity}\r\n");
            }
        }
    }
    csv
}

async fn export(
    State(state): State<DashboardState>,
    RoutePath((id, format)): RoutePath<(String, String)>,
) -> Result<Response, ApiError> {
    if !session_name(&id) {
        return Err(not_found());
    }
    let (content_type, body) = match format.as_str() {
        "csv" => (
            "text/csv; charset=utf-8",
            Body::from(equity_csv(&snapshot(&state, id.clone()).await?)),
        ),
        "json" => {
            let snapshot = snapshot(&state, id.clone()).await?;
            let data = serde_json::to_vec_pretty(&snapshot).map_err(server_error)?;
            ("application/json", Body::from(data))
        }
        "jsonl" => {
            if state.engine.read().await.session == id {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    "Finish the run before downloading its recording.",
                ));
            }
            let dir = session_dir(&state.research.root, &id).ok_or_else(not_found)?;
            let (path, _) = artifact(&dir, replay::FILE).ok_or_else(not_found)?;
            let file = tokio::fs::File::open(path).await.map_err(server_error)?;
            let stream = futures_util::stream::try_unfold(file, |mut file| async move {
                let mut bytes = vec![0_u8; 64 * 1024];
                let read = file.read(&mut bytes).await?;
                bytes.truncate(read);
                Ok::<_, std::io::Error>((read != 0).then_some((bytes, file)))
            });
            ("application/x-ndjson", Body::from_stream(stream))
        }
        _ => return Err(not_found()),
    };
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{id}.{format}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        body,
    )
        .into_response())
}

#[derive(Deserialize)]
struct Market {
    exchange: Exchange,
    symbol: String,
}

async fn market_chart(
    State(state): State<DashboardState>,
    Query(market): Query<Market>,
) -> ApiResult {
    let selection = exchange::Selection {
        exchange: market.exchange,
        symbol: market.symbol,
    }
    .normalize()
    .map_err(|error| api_error(StatusCode::BAD_REQUEST, error))?;
    let candles = exchange::candles(&state.client, selection.exchange, &selection.symbol, 121)
        .await
        .map_err(|error| {
            eprintln!(
                "Market chart {:?} {}: {error:#}",
                selection.exchange, selection.symbol
            );
            api_error(
                StatusCode::BAD_GATEWAY,
                "Market data is unavailable. Check the symbol and exchange connection.",
            )
        })?;
    Ok(Json(
        json!({ "exchange": selection.exchange, "symbol": selection.symbol, "candles": candles }),
    ))
}

#[derive(Deserialize)]
struct Catalog {
    exchange: Exchange,
}

async fn market_symbols(
    State(state): State<DashboardState>,
    Query(query): Query<Catalog>,
) -> ApiResult {
    let index = match query.exchange {
        Exchange::Binance => 0,
        Exchange::Bybit => 1,
    };
    if let Some((timestamp, symbols)) = &state.research.catalog.lock().await[index] {
        if timestamp.elapsed() < Duration::from_secs(300) {
            return Ok(Json(json!(symbols)));
        }
    }
    let symbols = exchange::instruments(&state.client, query.exchange)
        .await
        .map_err(|error| {
            eprintln!("Instrument search {:?}: {error:#}", query.exchange);
            api_error(
                StatusCode::BAD_GATEWAY,
                "The exchange symbol list is unavailable.",
            )
        })?;
    let payload = json!(symbols);
    state.research.catalog.lock().await[index] = Some((Instant::now(), symbols));
    Ok(Json(payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audit::Audit, engine::Event, Experiment, RunStatus};
    use std::sync::Arc;
    use tokio::sync::{mpsc, watch, RwLock};

    #[tokio::test]
    async fn finished_runs_can_be_browsed_replayed_and_exported() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(format!(
            "hebel-research-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let result = async {
            let config_text = include_str!("../config.toml");
            let config = Config::parse(config_text)?;
            let archived_id = "20261206T170200.123Z-1024-1";
            let archived = root.join(archived_id);
            let active = root.join("active");
            let interrupted = root.join("interrupted");
            for dir in [&active, &archived, &interrupted] {
                Audit::new(dir)?;
                fs::write(dir.join("config.toml"), config_text)?;
            }
            let mut recorder = replay::Recorder::open(&archived, config_text, None)?;
            recorder.event(1000, &Event::Tick)?;
            recorder.finish()?;
            let mut recorder = replay::Recorder::open(&interrupted, config_text, None)?;
            recorder.event(1000, &Event::Tick)?;
            drop(recorder);

            let mut experiment = Experiment::new(&config);
            experiment.portfolios[0].record(1000);
            checkpoint::Checkpoint::save(&archived, config_text.into(), experiment)?;
            assert!(session_dir(&root, "../other").is_none());
            assert!(session_dir(&root, "..").is_none());
            let items = list_runs(&root, "active")?;
            assert_eq!(items.first().unwrap().id, "active");
            let recorded = items.iter().find(|r| r.id == archived_id).unwrap();
            assert!(
                recorded.recording
                    && recorded.checkpoint
                    && recorded.replay_ready
                    && !recorded.active
            );
            let broken = items.iter().find(|r| r.id == "interrupted").unwrap();
            assert!(broken.recording && !broken.replay_ready && !broken.checkpoint);

            let (_, feed_health) = watch::channel(Vec::new());
            let (switches, _) = mpsc::channel(1);
            let state = DashboardState {
                engine: Arc::new(RwLock::new(RunStatus {
                    snapshot: json!({"portfolios": []}),
                    feed_health,
                    training: None,
                    session: "active".into(),
                })),
                checks: Arc::new(Semaphore::new(1)),
                client: exchange::client()?,
                switches,
                stale_ms: config.stale_ms,
                port: config.listen.port(),
                research: Arc::new(Research::new(root.clone())),
            };
            let csv = export(
                State(state.clone()),
                RoutePath((archived_id.into(), "csv".into())),
            )
            .await
            .map_err(|(status, _)| anyhow::anyhow!("CSV export {status}"))?;
            let body = axum::body::to_bytes(csv.into_body(), 512).await?;
            assert!(std::str::from_utf8(&body)?.contains("1000,Technical,1000"));
            let raw = export(
                State(state.clone()),
                RoutePath((archived_id.into(), "jsonl".into())),
            )
            .await
            .map_err(|(status, _)| anyhow::anyhow!("Raw export {status}"))?;
            let body = axum::body::to_bytes(raw.into_body(), 20000).await?;
            assert_eq!(body.as_ref(), fs::read(archived.join(replay::FILE))?);
            let Json(report) = backtest(State(state.clone()), RoutePath(archived_id.into()))
                .await
                .map_err(|(status, _)| anyhow::anyhow!("Replay {status}"))?;
            assert_eq!(report["recording"]["events"], 1);
            assert_eq!(report["result"]["session"], archived_id);
            assert!(matches!(
                backtest(State(state), RoutePath("active".into())).await,
                Err((StatusCode::CONFLICT, _))
            ));
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let cleanup = fs::remove_dir_all(&root);
        result?;
        cleanup?;
        Ok(())
    }
}
