use futures_util::StreamExt;
use std::{fs, io, io::IsTerminal, path::PathBuf};
use throw_core::naming::{safe_file_name, unique_path};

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
    let url = reqwest::Url::parse(&link)
        .map_err(|_| io::Error::other("that does not look like a throw link"))?;
    let downloads = crate::paths::app_dir("downloads")?;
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
    let progress = crate::ui::TransferProgress::receiving(name.clone(), url.to_string(), size);
    let ranges = head
        .headers()
        .get(reqwest::header::ACCEPT_RANGES)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("bytes"));

    if !std::io::stdout().is_terminal() {
        println!("Receiving {}...", name);
    }
    let task_progress = progress.clone();
    let transfer = async move {
        let download = async {
            if connections > 1 && ranges && size.is_some_and(|size| size > 8 * 1024 * 1024) {
                parallel_download(
                    client,
                    url,
                    downloads,
                    name,
                    size.unwrap_or_default(),
                    connections,
                    task_progress,
                )
                .await
            } else {
                single_download(client, url, downloads, name, size, task_progress).await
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
    total_size: Option<u64>,
    progress: crate::ui::TransferProgress,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let part = downloads.join(format!("{name}.part"));
    let mut offset = fs::metadata(&part)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    progress.set_transferred(offset);
    if offset > 0 && !std::io::stdout().is_terminal() {
        println!("Resuming from {}...", crate::human_bytes(offset));
    }
    let mut request = client.get(url);
    if offset > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
    }
    let mut response = request.send().await?;
    if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && offset > 0 {
        let url = response.url().clone();
        fs::remove_file(&part)?;
        drop(response);
        offset = 0;
        progress.set_transferred(0);
        response = client.get(url).send().await?;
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
        if start != offset || end < start || total_size.is_some_and(|size| total != Some(size)) {
            return Err(io::Error::other("sender returned a mismatched Content-Range").into());
        }
        if total.is_some_and(|size| end.checked_add(1) != Some(size)) {
            return Err(io::Error::other("sender returned an incomplete byte range").into());
        }
        (true, Some(end - start + 1))
    } else if status == reqwest::StatusCode::OK {
        offset = 0;
        progress.set_transferred(0);
        (
            false,
            total_size.or_else(|| content_length(response.headers())),
        )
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
    let mut file = options.open(&part).await?;
    use tokio::io::AsyncWriteExt;
    let _active = progress.begin_transfer();
    let mut stream = response.bytes_stream();
    let mut received = 0u64;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        file.write_all(&bytes).await?;
        received += bytes.len() as u64;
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
    let final_path = unique_path(&downloads, &name);
    fs::rename(&part, &final_path)?;
    let _ = crate::logs::write_entry(crate::logs::LogEntry {
        time: chrono::Utc::now(),
        event: "pull".into(),
        file: name,
        path: Some(final_path.display().to_string()),
        client: None,
        bytes: offset + received,
        status: Some("completed".into()),
    });
    Ok(final_path)
}

async fn parallel_download(
    client: reqwest::Client,
    url: reqwest::Url,
    downloads: PathBuf,
    name: String,
    size: u64,
    connections: usize,
    progress: crate::ui::TransferProgress,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let part = downloads.join(format!("{name}.part"));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&part)?;
    file.set_len(size)?;
    let _ = client
        .head(url.clone())
        .header("X-Toss-Event", "start")
        .header("X-Toss-Conns", connections.to_string())
        .header("X-Toss-Have", "0")
        .send()
        .await;
    let count = connections.clamp(1, 16);
    let chunk = size / count as u64;
    let mut workers = Vec::new();
    for index in 0..count {
        let start = index as u64 * chunk;
        let end = if index + 1 == count {
            size
        } else {
            start + chunk
        };
        let client = client.clone();
        let url = url.clone();
        let part = part.clone();
        let progress = progress.clone();
        workers.push(tokio::spawn(async move {
            let end_inclusive = end - 1;
            let expected = end - start;
            let range = format!("bytes={start}-{end_inclusive}");
            let response = client
                .get(url)
                .header(reqwest::header::RANGE, range)
                .header("X-Toss-Part", (index + 1).to_string())
                .send()
                .await
                .map_err(io::Error::other)?;
            if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                return Err(io::Error::other("sender did not return a byte range"));
            }
            if !content_range_matches(
                response
                    .headers()
                    .get(reqwest::header::CONTENT_RANGE)
                    .and_then(|value| value.to_str().ok()),
                start,
                end_inclusive,
                size,
            ) {
                return Err(io::Error::other(
                    "sender returned a mismatched Content-Range",
                ));
            }
            let _active = progress.begin_transfer();
            let offset = start;
            let mut stream = response.bytes_stream();
            let mut position = offset;
            let mut received = 0u64;
            let mut file = tokio::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(part)
                .await?;
            use tokio::io::{AsyncSeekExt, AsyncWriteExt};
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(io::Error::other)?;
                file.seek(std::io::SeekFrom::Start(position)).await?;
                file.write_all(&chunk).await?;
                position += chunk.len() as u64;
                received += chunk.len() as u64;
                progress.add_bytes(chunk.len() as u64);
                if received > expected {
                    return Err(io::Error::other(
                        "sender returned more bytes than requested",
                    ));
                }
            }
            if received != expected {
                return Err(io::Error::other(format!(
                    "range ended early: received {received} of {expected} bytes"
                )));
            }
            file.flush().await?;
            Ok::<(), io::Error>(())
        }));
    }
    let mut failure = None;
    for worker in workers {
        match worker.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                failure.get_or_insert_with(|| error.to_string());
            }
            Err(error) => {
                failure.get_or_insert_with(|| format!("range worker failed: {error}"));
            }
        }
    }
    if let Some(error) = failure {
        return Err(io::Error::other(format!("parallel download failed: {error}")).into());
    }
    drop(file);
    let notify = client
        .head(url)
        .header("X-Toss-Event", "done")
        .header("X-Toss-Conns", connections.to_string())
        .send()
        .await;
    if let Ok(response) = notify {
        drop(response);
    }
    let final_path = unique_path(&downloads, &name);
    fs::rename(&part, &final_path)?;
    let _ = crate::logs::write_entry(crate::logs::LogEntry {
        time: chrono::Utc::now(),
        event: "pull".into(),
        file: name,
        path: Some(final_path.display().to_string()),
        client: None,
        bytes: size,
        status: Some(format!("completed over {connections} connections")),
    });
    Ok(final_path)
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
    use super::{content_length, content_range_matches, parse_content_range};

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
}
