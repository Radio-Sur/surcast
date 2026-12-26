use std::collections::BTreeMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::IntoResponse;
use axum::Json;
use chrono::{DateTime, NaiveDate, Utc};
use futures::{stream, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::entry::{Entry, Filter, Level, Source};
use super::level::Detail;
use super::store::LogStore;
use crate::errors::AppError;

const MAX_LIMIT: usize = 500;
/// A live view ends after this time and the panel opens the next one, which
/// checks again whether the account may still read logs.
const STREAM_LIFETIME: Duration = Duration::from_secs(5 * 60);
const CHUNK: usize = 64 * 1024;

/// A search may go through all files. More at once would only slow each other
/// down and take the disk from the music.
static SEARCHES: Semaphore = Semaphore::const_new(2);

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    source: Source,
    level: Option<Level>,
    q: Option<String>,
    target: Option<String>,
    station_id: Option<Uuid>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    before: Option<u64>,
    limit: Option<usize>,
}

#[derive(Serialize)]
pub struct EntryList {
    entries: Vec<Entry>,
    has_more: bool,
}

/// Stops a search whose client is gone.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub async fn list(State(logs): State<Arc<LogStore>>, Query(query): Query<ListQuery>) -> Result<Json<EntryList>, AppError> {
    let filter = Filter::new(query.level, query.q.as_deref(), query.target.as_deref(), query.station_id).between(query.from, query.to);
    let limit = query.limit.unwrap_or(100).clamp(1, MAX_LIMIT);
    let _turn = SEARCHES.acquire().await.expect("never closed");
    let guard = CancelOnDrop(Arc::default());
    let cancelled = guard.0.clone();
    let page = tokio::task::spawn_blocking(move || logs.search(query.source, &filter, query.before, limit, &cancelled))
        .await
        .map_err(|error| AppError::internal(format!("log search failed: {error}")))?;
    Ok(Json(EntryList {
        entries: page.entries,
        has_more: page.has_more,
    }))
}

#[derive(Debug, Deserialize)]
pub struct StreamQuery {
    #[serde(default)]
    source: Source,
    level: Option<Level>,
    q: Option<String>,
    target: Option<String>,
    station_id: Option<Uuid>,
    /// The newest entry the client has, so that nothing is lost in between.
    after: Option<u64>,
}

/// New entries as they come. A client that is too slow is told with `missed`
/// how many it lost.
pub async fn stream(State(logs): State<Arc<LogStore>>, Query(query): Query<StreamQuery>) -> impl IntoResponse {
    let filter = Filter::new(query.level, query.q.as_deref(), query.target.as_deref(), query.station_id);
    let (missed, live) = logs.follow(query.source, query.after);
    let live = stream::unfold(live, |mut live| async move {
        match live.recv().await {
            Ok(entry) => Some((Ok(entry), live)),
            Err(RecvError::Lagged(missed)) => Some((Err(missed), live)),
            Err(RecvError::Closed) => None,
        }
    });
    let events = stream::iter(missed.into_iter().map(Ok))
        .chain(live)
        .filter_map(move |item| std::future::ready(event(item, &filter)))
        .take_until(tokio::time::sleep(STREAM_LIFETIME));
    // Proxies must not hold the entries back.
    ([("x-accel-buffering", "no")], sse(events))
}

fn event(item: Result<Arc<Entry>, u64>, filter: &Filter) -> Option<Event> {
    match item {
        Ok(entry) if filter.matches(&entry) => Event::default().event("entry").json_data(&*entry).ok(),
        Ok(_) => None,
        Err(missed) => Some(Event::default().event("missed").data(missed.to_string())),
    }
}

fn sse(events: impl Stream<Item = Event> + Send + 'static) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    Sse::new(events.map(Ok)).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

#[derive(Serialize)]
struct Day {
    source: Source,
    date: NaiveDate,
    bytes: u64,
}

#[derive(Serialize)]
pub struct Days {
    /// Newest first.
    days: Vec<Day>,
    /// Why the logs are only kept in memory at the moment.
    disk_error: Option<String>,
}

fn read_error(error: std::io::Error) -> AppError {
    AppError::internal(format!("cannot read the log files: {error}"))
}

pub async fn days(State(logs): State<Arc<LogStore>>) -> Result<Json<Days>, AppError> {
    let disk_error = logs.disk_error();
    let mut days = Vec::new();
    for source in Source::ALL {
        let files = match logs.files(source) {
            Ok(files) => files,
            // Already known, and there is nothing to download.
            Err(_) if disk_error.is_some() => continue,
            Err(error) => return Err(read_error(error)),
        };
        let mut sizes = BTreeMap::new();
        for file in files {
            *sizes.entry(file.date).or_default() += file.bytes;
        }
        days.extend(sizes.into_iter().rev().map(|(date, bytes)| Day { source, date, bytes }));
    }
    Ok(Json(Days { days, disk_error }))
}

#[derive(Debug, Deserialize)]
pub struct DownloadQuery {
    #[serde(default)]
    source: Source,
    date: NaiveDate,
}

/// All files of a day one after another, one JSON object per line.
pub async fn download(State(logs): State<Arc<LogStore>>, Query(query): Query<DownloadQuery>) -> Result<impl IntoResponse, AppError> {
    let DownloadQuery { source, date } = query;
    let files: Vec<_> = logs
        .files(source)
        .map_err(read_error)?
        .into_iter()
        .filter(|file| file.date == date)
        .collect();
    if files.is_empty() {
        return Err(AppError::not_found("There is no log of this day".into()));
    }
    let content = stream::iter(files)
        .then(|file| async move { tokio::fs::File::open(file.path).await })
        .flat_map(|file| match file {
            Ok(file) => stream::unfold(Some(file), read_chunk).left_stream(),
            Err(error) => stream::iter([Err(error)]).right_stream(),
        });
    let file_name = format!("attachment; filename=\"surcast-{}-{date}.jsonl\"", source.as_str());
    Ok((
        [
            (header::CONTENT_TYPE, "application/x-ndjson".to_owned()),
            (header::CONTENT_DISPOSITION, file_name),
        ],
        Body::from_stream(content),
    ))
}

async fn read_chunk(file: Option<tokio::fs::File>) -> Option<(std::io::Result<Bytes>, Option<tokio::fs::File>)> {
    let mut file = file?;
    let mut chunk = Vec::with_capacity(CHUNK);
    match file.read_buf(&mut chunk).await {
        Ok(0) => None,
        Ok(_) => Some((Ok(chunk.into()), Some(file))),
        Err(error) => Some((Err(error), None)),
    }
}

#[derive(Serialize, Deserialize)]
pub struct LevelSetting {
    level: Detail,
}

pub async fn get_level(State(logs): State<Arc<LogStore>>) -> Json<LevelSetting> {
    Json(LevelSetting { level: logs.level().get() })
}

pub async fn set_level(State(logs): State<Arc<LogStore>>, Json(setting): Json<LevelSetting>) -> Result<Json<LevelSetting>, AppError> {
    logs.level()
        .set(setting.level)
        .map_err(|error| AppError::internal(format!("cannot change the log level: {error}")))?;
    Ok(Json(setting))
}
