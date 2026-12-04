use crate::resume::{
    self, DownloadLock, DownloadState, PARALLEL_SEGMENT_SIZE, TransferPaths, Validator,
};
use futures_util::StreamExt;
use std::{
    fs, io,
    io::IsTerminal,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use throw_core::naming::{move_to_unique_path, safe_file_name};
use tokio::sync::Mutex;

const MAX_RANGE_ATTEMPTS: usize = 3;

pub async fn download(
    link: String,
    connections: usize,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if !(1..=16).contains(&connections) {
        return Err(io::Error::other("connections must be between 1 and 16").into());
    }
    let mut link = link.trim().to_owned();
    if !link.contains("://") {
        link = format!("http://{link}");
    }
    let mut url = reqwest::Url::parse(&link)
        .map_err(|_| io::Error::other("that does not look like a throw link"))?;
    url.set_fragment(None);
    let downloads = crate::paths::app_dir("downloads")?;
    let paths = TransferPaths::new(&downloads, &url);
    let download_lock = Arc::new(DownloadLock::acquire(&paths.lock)?);
    let fallback_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|name| !name.is_empty())
        .unwrap_or("download");
    let fallback_name = safe_file_name(fallback_name);

    let client = reqwest::Client::builder()
        .user_agent(format!("throw/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let head = client.head(url.clone()).send().await?;
    if !head.status().is_success() {
        return Err(io::Error::other(format!("sender refused: {}", head.status())).into());
    }
    let mut name = fallback_name;
    if let Some(parsed) = head
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|disposition| crate::disposition_name(disposition.to_str().ok()))
    {
        name = parsed;
    }
    let size = content_length(head.headers());
    let validator = Validator::from_headers(head.headers());
    let progress = crate::ui::TransferProgress::receiving(name.clone(), url.to_string(), size);
    let ranges = head
        .headers()
        .get(reqwest::header::ACCEPT_RANGES)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("bytes"));
    drop(head);

    if !std::io::stdout().is_terminal() {
        println!("Receiving {}...", name);
    }
    let task_progress = progress.clone();
    let transfer = async move {
        let download = async move {
            if connections > 1 && ranges && size.is_some_and(|size| size > 8 * 1024 * 1024) {
                parallel_download(
                    client,
                    url,
                    downloads,
                    name,
                    size.unwrap_or_default(),
                    validator,
                    connections,
                    paths,
                    download_lock,
                    task_progress.clone(),
                )
                .await
            } else {
                single_download(
                    client,
                    url,
                    downloads,
                    name,
                    size,
                    validator,
                    paths,
                    task_progress.clone(),
                )
                .await
            }
        };
        tokio::select! {
            result = download => result,
            signal = tokio::signal::ctrl_c() => {
                signal?;
                Err(io::Error::new(io::ErrorKind::Interrupted, "download interrupted").into())
            }
        }
    };
    crate::ui::run(progress, true, transfer).await
}

async fn single_download(
    client: reqwest::Client,
    url: reqwest::Url,
    downloads: PathBuf,
    name: String,
    mut total_size: Option<u64>,
    mut validator: Option<Validator>,
    paths: TransferPaths,
    progress: crate::ui::TransferProgress,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let state = DownloadState::Single {
        url: url.to_string(),
        size: total_size,
        validator: validator.clone(),
    };
    let saved_state = load_state_or_reset(&paths)?;
    let part_size = file_size(&paths.part)?;
    let can_resume = validator.is_some()
        && saved_state.as_ref() == Some(&state)
        && part_size > 0
        && total_size.is_none_or(|size| part_size <= size);
    if !can_resume {
        if part_size > 0 {
            eprintln!("Discarding an unverified partial file and restarting the download.");
        }
        resume::remove_if_exists(&paths.part)?;
        resume::remove_if_exists(&paths.state)?;
    }
    if validator.is_some() {
        resume::save_state(&paths.state, &state)?;
    }
    let mut offset = if can_resume { part_size } else { 0 };
    progress.set_transferred(offset);
    if offset > 0 && !std::io::stdout().is_terminal() {
        println!("Resuming from {}...", crate::human_bytes(offset));
    }
    if total_size == Some(offset) && offset > 0 {
        return finish_download(&downloads, &name, &paths, offset, false);
    }

    let mut request = client.get(url.clone());
    if offset > 0 {
        request = request
            .header(reqwest::header::RANGE, format!("bytes={offset}-"))
            .header(
                reqwest::header::IF_RANGE,
                validator
                    .as_ref()
                    .expect("resuming requires a validator")
                    .as_str(),
            );
    }
    let mut response = request.send().await?;
    if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && offset > 0 {
        resume::remove_if_exists(&paths.part)?;
        resume::remove_if_exists(&paths.state)?;
        drop(response);
        offset = 0;
        progress.set_transferred(0);
        response = client.get(url.clone()).send().await?;
    }
    let status = response.status();
    let (append, expected_bytes) = if status == reqwest::StatusCode::PARTIAL_CONTENT {
        let (start, end, total) = parse_content_range(
            response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok()),
        )
        .ok_or_else(|| io::Error::other("sender returned an invalid Content-Range"))?;
        if offset == 0
            || start != offset
            || end < start
            || total_size.is_some_and(|size| total != Some(size))
            || validator
                .as_ref()
                .is_some_and(|validator| !validator.matches_headers(response.headers()))
        {
            return Err(io::Error::other("sender returned a mismatched partial response").into());
        }
        if total.is_some_and(|size| end.checked_add(1) != Some(size)) {
            return Err(io::Error::other("sender returned an incomplete byte range").into());
        }
        (true, Some(end - start + 1))
    } else if status == reqwest::StatusCode::OK {
        offset = 0;
        total_size = content_length(response.headers()).or(total_size);
        validator = Validator::from_headers(response.headers());
        progress.set_total(total_size);
        progress.set_transferred(0);
        if let Some(validator) = &validator {
            resume::save_state(
                &paths.state,
                &DownloadState::Single {
                    url: url.to_string(),
                    size: total_size,
                    validator: Some(validator.clone()),
                },
            )?;
        } else {
            resume::remove_if_exists(&paths.state)?;
        }
        (false, total_size)
    } else {
        return Err(io::Error::other(format!("sender refused download: {status}")).into());
    };
    let mut options = tokio::fs::OpenOptions::new();
    options.create(true).write(true);
    if append {
        options.append(true);
    } else {
        options.truncate(true);
    }
    let mut file = options.open(&paths.part).await?;
    use tokio::io::AsyncWriteExt;
    let _active = progress.begin_transfer();
    let mut stream = response.bytes_stream();
    let mut received = 0u64;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        received = received
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("download size overflow"))?;
        if expected_bytes.is_some_and(|expected| received > expected) {
            return Err(io::Error::other("sender returned more bytes than expected").into());
        }
        file.write_all(&bytes).await?;
        progress.add_bytes(bytes.len() as u64);
    }
    if expected_bytes.is_some_and(|expected| received != expected) {
        return Err(io::Error::other(format!(
            "download ended early: received {received} of {} bytes",
            expected_bytes.unwrap_or_default()
        ))
        .into());
    }
    file.flush().await?;
    drop(file);
    finish_download(&downloads, &name, &paths, offset + received, false)
}

async fn parallel_download(
    client: reqwest::Client,
    url: reqwest::Url,
    downloads: PathBuf,
    name: String,
    size: u64,
    validator: Option<Validator>,
    connections: usize,
    paths: TransferPaths,
    download_lock: Arc<DownloadLock>,
    progress: crate::ui::TransferProgress,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let segment_count = usize::try_from(size.div_ceil(PARALLEL_SEGMENT_SIZE))
        .map_err(|_| io::Error::other("file has too many download segments"))?;
    let expected_state = DownloadState::Parallel {
        url: url.to_string(),
        size,
        validator: validator.clone(),
        segment_size: PARALLEL_SEGMENT_SIZE,
        completed: vec![false; segment_count],
    };
    let saved_state = load_state_or_reset(&paths)?;
    let part_size = file_size(&paths.part)?;
    let completed = match (validator.is_some(), saved_state) {
        (
            true,
            Some(DownloadState::Parallel {
                url: saved_url,
                size: saved_size,
                validator: saved_validator,
                segment_size,
                completed,
            }),
        ) if saved_url == url.as_str()
            && saved_size == size
            && saved_validator == validator
            && segment_size == PARALLEL_SEGMENT_SIZE
            && completed.len() == segment_count
            && part_size == size =>
        {
            completed
        }
        _ => vec![false; segment_count],
    };
    let resuming = completed.iter().any(|done| *done);
    if !resuming {
        if part_size > 0 {
            eprintln!("Discarding unverified parallel data and restarting the download.");
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&paths.part)?;
        file.set_len(size)?;
    }
    let state = Arc::new(Mutex::new(match expected_state {
        DownloadState::Parallel {
            url,
            size,
            validator,
            segment_size,
            ..
        } => DownloadState::Parallel {
            url,
            size,
            validator,
            segment_size,
            completed,
        },
        DownloadState::Single { .. } => unreachable!(),
    }));
    {
        let state_guard = state.lock().await;
        resume::save_state(&paths.state, &state_guard)?;
    }
    let done_bytes = match &*state.lock().await {
        DownloadState::Parallel {
            completed,
            segment_size,
            size,
            ..
        } => completed_bytes(completed, *segment_size, *size),
        DownloadState::Single { .. } => unreachable!(),
    };
    progress.set_transferred(done_bytes);
    if resuming && !std::io::stdout().is_terminal() {
        println!(
            "Resuming parallel download from {}...",
            crate::human_bytes(done_bytes)
        );
    }

    let _ = client
        .head(url.clone())
        .header("X-Toss-Event", "start")
        .header("X-Toss-Conns", connections.to_string())
        .header("X-Toss-Have", done_bytes.to_string())
        .send()
        .await;

    let pending = {
        let state = state.lock().await;
        match &*state {
            DownloadState::Parallel { completed, .. } => completed
                .iter()
                .enumerate()
                .filter_map(|(index, done)| (!done).then_some(index))
                .collect::<Vec<_>>(),
            DownloadState::Single { .. } => unreachable!(),
        }
    };
    let pending = Arc::new(pending);
    let next = Arc::new(AtomicUsize::new(0));
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..connections.min(pending.len()) {
        let pending = pending.clone();
        let next = next.clone();
        let state = state.clone();
        let client = client.clone();
        let url = url.clone();
        let part = paths.part.clone();
        let state_path = paths.state.clone();
        let validator = validator.clone();
        let download_lock = download_lock.clone();
        let progress = progress.clone();
        workers.spawn(async move {
            let _download_lock = download_lock;
            loop {
                let job = next.fetch_add(1, Ordering::Relaxed);
                let Some(&index) = pending.get(job) else {
                    return Ok::<(), String>(());
                };
                let start = index as u64 * PARALLEL_SEGMENT_SIZE;
                let end = start.saturating_add(PARALLEL_SEGMENT_SIZE).min(size);
                if let Err(error) = download_segment(
                    &client,
                    &url,
                    &part,
                    start,
                    end,
                    size,
                    index,
                    validator.as_ref(),
                    &progress,
                )
                .await
                {
                    return Err(error.to_string());
                }
                let mut state_guard = state.lock().await;
                if let DownloadState::Parallel { completed, .. } = &mut *state_guard {
                    completed[index] = true;
                }
                if let Err(error) = resume::save_state(&state_path, &state_guard) {
                    return Err(error.to_string());
                }
                progress.add_completed(end - start);
            }
        });
    }
    let mut failure = None;
    while let Some(result) = workers.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                failure.get_or_insert(error);
            }
            Err(error) => {
                failure.get_or_insert_with(|| format!("range worker failed: {error}"));
            }
        }
    }
    if let Some(error) = failure {
        return Err(io::Error::other(format!("parallel download failed: {error}")).into());
    }
    drop(
        client
            .head(url)
            .header("X-Toss-Event", "done")
            .header("X-Toss-Conns", connections.to_string())
            .send()
            .await,
    );
    finish_download(&downloads, &name, &paths, size, true)
}

async fn download_segment(
    client: &reqwest::Client,
    url: &reqwest::Url,
    part: &Path,
    start: u64,
    end: u64,
    total_size: u64,
    index: usize,
    validator: Option<&Validator>,
    progress: &crate::ui::TransferProgress,
) -> io::Result<()> {
    let expected = end - start;
    let mut last_error = String::new();
    for attempt in 0..MAX_RANGE_ATTEMPTS {
        match download_segment_attempt(
            client, url, part, start, end, total_size, index, validator, progress,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(RangeAttemptError::Fatal(error)) => return Err(io::Error::other(error)),
            Err(RangeAttemptError::Retryable(error)) => {
                last_error = error;
                if attempt + 1 < MAX_RANGE_ATTEMPTS {
                    tokio::time::sleep(Duration::from_millis(250 * (1 << attempt))).await;
                }
            }
        }
    }
    Err(io::Error::other(format!(
        "segment {index} failed after {MAX_RANGE_ATTEMPTS} attempts ({expected} bytes): {last_error}"
    )))
}

enum RangeAttemptError {
    Retryable(String),
    Fatal(String),
}

async fn download_segment_attempt(
    client: &reqwest::Client,
    url: &reqwest::Url,
    part: &Path,
    start: u64,
    end: u64,
    total_size: u64,
    index: usize,
    validator: Option<&Validator>,
    progress: &crate::ui::TransferProgress,
) -> Result<(), RangeAttemptError> {
    let end_inclusive = end - 1;
    let expected = end - start;
    let mut request = client
        .get(url.clone())
        .header(
            reqwest::header::RANGE,
            format!("bytes={start}-{end_inclusive}"),
        )
        .header("X-Toss-Part", (index + 1).to_string());
    if let Some(validator) = validator {
        request = request.header(reqwest::header::IF_RANGE, validator.as_str());
    }
    let response = request
        .send()
        .await
        .map_err(|error| RangeAttemptError::Retryable(error.to_string()))?;
    let status = response.status();
    if status != reqwest::StatusCode::PARTIAL_CONTENT {
        let message = format!("sender returned {status} for segment {index}");
        if status.is_server_error()
            || status == reqwest::StatusCode::TOO_MANY_REQUESTS
            || status == reqwest::StatusCode::REQUEST_TIMEOUT
        {
            return Err(RangeAttemptError::Retryable(message));
        }
        return Err(RangeAttemptError::Fatal(message));
    }
    if validator.is_some_and(|validator| !validator.matches_headers(response.headers())) {
        return Err(RangeAttemptError::Fatal(
            "source validator changed during parallel download; rerun to restart safely".to_owned(),
        ));
    }
    if !content_range_matches(
        response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok()),
        start,
        end_inclusive,
        total_size,
    ) {
        return Err(RangeAttemptError::Fatal(
            "sender returned a mismatched Content-Range".to_owned(),
        ));
    }
    let _active = progress.begin_transfer();
    let mut stream = response.bytes_stream();
    let mut position = start;
    let mut received = 0u64;
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(part)
        .await
        .map_err(|error| RangeAttemptError::Fatal(error.to_string()))?;
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| RangeAttemptError::Retryable(error.to_string()))?;
        received = received
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| RangeAttemptError::Fatal("range size overflow".to_owned()))?;
        if received > expected {
            return Err(RangeAttemptError::Fatal(
                "sender returned more bytes than requested".to_owned(),
            ));
        }
        file.seek(std::io::SeekFrom::Start(position))
            .await
            .map_err(|error| RangeAttemptError::Fatal(error.to_string()))?;
        file.write_all(&chunk)
            .await
            .map_err(|error| RangeAttemptError::Fatal(error.to_string()))?;
        position += chunk.len() as u64;
        progress.add_network_bytes(chunk.len() as u64);
    }
    if received != expected {
        return Err(RangeAttemptError::Retryable(format!(
            "range ended early: received {received} of {expected} bytes"
        )));
    }
    file.flush()
        .await
        .map_err(|error| RangeAttemptError::Fatal(error.to_string()))?;
    file.sync_data()
        .await
        .map_err(|error| RangeAttemptError::Fatal(error.to_string()))?;
    Ok(())
}

fn finish_download(
    downloads: &Path,
    name: &str,
    paths: &TransferPaths,
    bytes: u64,
    parallel: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let final_path = move_to_unique_path(&paths.part, downloads, name)?;
    if let Err(error) = resume::remove_if_exists(&paths.state) {
        eprintln!("Warning: could not remove download resume state: {error}");
    }
    let _ = crate::logs::write_entry(crate::logs::LogEntry {
        time: chrono::Utc::now(),
        event: "pull".into(),
        file: name.to_owned(),
        path: Some(final_path.display().to_string()),
        client: None,
        bytes,
        status: Some(if parallel {
            "completed with resumable parallel ranges".into()
        } else {
            "completed".into()
        }),
    });
    Ok(final_path)
}

fn load_state_or_reset(paths: &TransferPaths) -> io::Result<Option<DownloadState>> {
    match resume::load_state(&paths.state) {
        Ok(state) => Ok(state),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            eprintln!("Saved resume state is invalid; restarting safely.");
            resume::remove_if_exists(&paths.part)?;
            resume::remove_if_exists(&paths.state)?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn file_size(path: &Path) -> io::Result<u64> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn completed_bytes(completed: &[bool], segment_size: u64, total_size: u64) -> u64 {
    completed
        .iter()
        .enumerate()
        .filter(|(_, done)| **done)
        .map(|(index, _)| {
            let start = (index as u64).saturating_mul(segment_size);
            total_size.saturating_sub(start).min(segment_size)
        })
        .sum()
}

fn parse_content_range(value: Option<&str>) -> Option<(u64, u64, Option<u64>)> {
    let (unit, value) = value?.split_once(' ')?;
    if unit != "bytes" {
        return None;
    }
    let (range, total) = value.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((
        start.parse().ok()?,
        end.parse().ok()?,
        if total == "*" {
            None
        } else {
            Some(total.parse().ok()?)
        },
    ))
}

fn content_length(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

fn content_range_matches(value: Option<&str>, start: u64, end: u64, total: u64) -> bool {
    parse_content_range(value) == Some((start, end, Some(total)))
}

#[cfg(test)]
mod tests {
    use super::{
        completed_bytes, content_length, content_range_matches, parallel_download,
        parse_content_range, single_download,
    };
    use crate::{
        resume::{
            self, DownloadLock, DownloadState, PARALLEL_SEGMENT_SIZE, TransferPaths, Validator,
        },
        ui::TransferProgress,
    };
    use axum::{
        Router,
        body::Body,
        extract::State,
        http::{
            HeaderMap, HeaderValue, Method, StatusCode,
            header::{
                ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE,
                RANGE,
            },
        },
        response::Response,
    };
    use std::{
        path::Path,
        sync::{Arc, Mutex},
        time::Duration,
    };

    #[derive(Clone)]
    struct Fixture(Arc<Mutex<FixtureData>>);

    struct FixtureData {
        body: Arc<Vec<u8>>,
        etag: String,
        range_starts: Vec<u64>,
        fail_once_at: Option<u64>,
        fail_always_at: Option<u64>,
    }

    fn fixture(body: Vec<u8>, etag: &str) -> Fixture {
        Fixture(Arc::new(Mutex::new(FixtureData {
            body: Arc::new(body),
            etag: etag.to_owned(),
            range_starts: Vec::new(),
            fail_once_at: None,
            fail_always_at: None,
        })))
    }

    async fn start_fixture(fixture: Fixture) -> (reqwest::Url, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(fixture_handler).with_state(fixture);
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (
            reqwest::Url::parse(&format!("http://{address}/payload.bin")).unwrap(),
            task,
        )
    }

    async fn fixture_handler(
        State(fixture): State<Fixture>,
        method: Method,
        headers: HeaderMap,
    ) -> Response {
        let range = headers
            .get(RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("bytes="))
            .and_then(|value| value.split_once('-'))
            .and_then(|(start, end)| {
                Some((
                    start.parse::<u64>().ok()?,
                    if end.is_empty() {
                        u64::MAX
                    } else {
                        end.parse::<u64>().ok()?
                    },
                ))
            });
        let (body, etag, range, fail) = {
            let mut state = fixture.0.lock().unwrap();
            let etag = state.etag.clone();
            let matches_if_range = headers
                .get(IF_RANGE)
                .and_then(|value| value.to_str().ok())
                .is_none_or(|value| value == etag);
            if let Some((start, _)) = range {
                state.range_starts.push(start);
            }
            let range = range
                .filter(|_| matches_if_range)
                .map(|(start, end)| (start, end.min(state.body.len().saturating_sub(1) as u64)));
            let fail = if let Some((start, _)) = range {
                if state.fail_always_at == Some(start) {
                    true
                } else if state.fail_once_at == Some(start) {
                    state.fail_once_at = None;
                    true
                } else {
                    false
                }
            } else {
                false
            };
            (state.body.clone(), etag, range, fail)
        };
        if fail {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            return response;
        }

        let (status, start, end) = match range {
            Some((start, end)) if end < body.len() as u64 && start <= end => {
                (StatusCode::PARTIAL_CONTENT, start, end)
            }
            _ => (StatusCode::OK, 0, body.len().saturating_sub(1) as u64),
        };
        let response_length = if status == StatusCode::PARTIAL_CONTENT {
            end - start + 1
        } else {
            body.len() as u64
        };
        let bytes = if method == Method::HEAD || body.is_empty() {
            Vec::new()
        } else {
            body[start as usize..=end as usize].to_vec()
        };
        let mut response = Response::new(Body::from(bytes));
        *response.status_mut() = status;
        response.headers_mut().insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&response_length.to_string()).unwrap(),
        );
        response
            .headers_mut()
            .insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        response
            .headers_mut()
            .insert(ETAG, HeaderValue::from_str(&etag).unwrap());
        response.headers_mut().insert(
            CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment; filename=\"payload.bin\""),
        );
        if status == StatusCode::PARTIAL_CONTENT {
            response.headers_mut().insert(
                CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes {start}-{end}/{}", body.len())).unwrap(),
            );
        }
        response
    }

    fn download_state_path(
        downloads: &Path,
        url: &reqwest::Url,
        size: u64,
        validator: Validator,
    ) -> TransferPaths {
        let paths = TransferPaths::new(downloads, url);
        resume::save_state(
            &paths.state,
            &DownloadState::Single {
                url: url.to_string(),
                size: Some(size),
                validator: Some(validator),
            },
        )
        .unwrap();
        paths
    }

    #[test]
    fn parses_and_checks_content_ranges() {
        assert_eq!(
            parse_content_range(Some("bytes 5-9/20")),
            Some((5, 9, Some(20)))
        );
        assert_eq!(parse_content_range(Some("bytes 5-9/*")), Some((5, 9, None)));
        assert!(content_range_matches(Some("bytes 5-9/20"), 5, 9, 20));
        assert!(!content_range_matches(Some("bytes 5-8/20"), 5, 9, 20));
    }

    #[test]
    fn reads_content_length_from_headers() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::CONTENT_LENGTH, "25".parse().unwrap());
        assert_eq!(content_length(&headers), Some(25));
    }

    #[test]
    fn counts_only_completed_segments_in_progress() {
        assert_eq!(completed_bytes(&[true, false, true], 4, 10), 6);
        assert_eq!(completed_bytes(&[true, true], 8, 15), 15);
        assert_eq!(
            completed_bytes(&[false, true], u64::MAX / 2 + 1, u64::MAX),
            u64::MAX / 2
        );
    }

    #[tokio::test]
    async fn resumes_a_single_stream_using_its_etag() {
        let bytes = (0..512 * 1024)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let fixture = fixture(bytes.clone(), "\"stable\"");
        let (url, server) = start_fixture(fixture.clone()).await;
        let directory = tempfile::tempdir().unwrap();
        let validator = Validator::ETag("\"stable\"".to_owned());
        let paths = download_state_path(
            directory.path(),
            &url,
            bytes.len() as u64,
            validator.clone(),
        );
        let _lock = DownloadLock::acquire(&paths.lock).unwrap();
        let prefix = 128 * 1024;
        std::fs::write(&paths.part, &bytes[..prefix]).unwrap();
        let output = single_download(
            reqwest::Client::new(),
            url,
            directory.path().to_path_buf(),
            "payload.bin".to_owned(),
            Some(bytes.len() as u64),
            Some(validator),
            paths.clone(),
            TransferProgress::receiving("payload.bin", "test", Some(bytes.len() as u64)),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(output).unwrap(), bytes);
        assert_eq!(fixture.0.lock().unwrap().range_starts, vec![prefix as u64]);
        server.abort();
    }

    #[tokio::test]
    async fn restarts_a_stale_single_stream_when_if_range_changes() {
        let bytes = (0..512 * 1024)
            .map(|index| (index % 239) as u8)
            .collect::<Vec<_>>();
        let fixture = fixture(bytes.clone(), "\"new-version\"");
        let (url, server) = start_fixture(fixture.clone()).await;
        let directory = tempfile::tempdir().unwrap();
        let old_validator = Validator::ETag("\"old-version\"".to_owned());
        let paths = download_state_path(
            directory.path(),
            &url,
            bytes.len() as u64,
            old_validator.clone(),
        );
        let _lock = DownloadLock::acquire(&paths.lock).unwrap();
        let prefix = 64 * 1024;
        std::fs::write(&paths.part, vec![0; prefix]).unwrap();
        let output = single_download(
            reqwest::Client::new(),
            url,
            directory.path().to_path_buf(),
            "payload.bin".to_owned(),
            Some(bytes.len() as u64),
            Some(old_validator),
            paths.clone(),
            TransferProgress::receiving("payload.bin", "test", Some(bytes.len() as u64)),
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(output).unwrap(), bytes);
        assert_eq!(fixture.0.lock().unwrap().range_starts, vec![prefix as u64]);
        server.abort();
    }

    #[tokio::test]
    async fn retries_and_resumes_completed_parallel_segments() {
        let size = (3 * PARALLEL_SEGMENT_SIZE) as usize;
        let bytes = (0..size)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        let fixture = fixture(bytes.clone(), "\"parallel-v1\"");
        {
            let mut state = fixture.0.lock().unwrap();
            state.fail_once_at = Some(0);
            state.fail_always_at = Some(PARALLEL_SEGMENT_SIZE);
        }
        let (url, server) = start_fixture(fixture.clone()).await;
        let directory = tempfile::tempdir().unwrap();
        let paths = TransferPaths::new(directory.path(), &url);
        let download_lock = Arc::new(DownloadLock::acquire(&paths.lock).unwrap());
        let client = reqwest::Client::new();
        let validator = Some(Validator::ETag("\"parallel-v1\"".to_owned()));
        let progress = TransferProgress::receiving("payload.bin", "test", Some(size as u64));
        assert!(
            parallel_download(
                client.clone(),
                url.clone(),
                directory.path().to_path_buf(),
                "payload.bin".to_owned(),
                size as u64,
                validator.clone(),
                3,
                TransferPaths::new(directory.path(), &url),
                download_lock.clone(),
                progress.clone(),
            )
            .await
            .is_err()
        );
        let saved = resume::load_state(&paths.state).unwrap().unwrap();
        assert!(matches!(
            saved,
            DownloadState::Parallel { completed, .. }
                if completed == vec![true, false, true]
        ));
        {
            let mut state = fixture.0.lock().unwrap();
            state.fail_always_at = None;
        }
        let output = parallel_download(
            client,
            url.clone(),
            directory.path().to_path_buf(),
            "payload.bin".to_owned(),
            size as u64,
            validator,
            3,
            paths.clone(),
            download_lock,
            progress,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(output).unwrap(), bytes);
        let requests = fixture.0.lock().unwrap().range_starts.clone();
        assert_eq!(requests.iter().filter(|&&start| start == 0).count(), 2);
        assert_eq!(
            requests
                .iter()
                .filter(|&&start| start == PARALLEL_SEGMENT_SIZE)
                .count(),
            4
        );
        assert_eq!(
            requests
                .iter()
                .filter(|&&start| start == 2 * PARALLEL_SEGMENT_SIZE)
                .count(),
            1
        );
        server.abort();
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
