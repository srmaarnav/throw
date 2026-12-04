use futures_util::StreamExt;
use std::{fs, io, path::PathBuf};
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
    let size = head.content_length();
    let ranges = head
        .headers()
        .get(reqwest::header::ACCEPT_RANGES)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("bytes"));

    if connections > 1 && ranges && size.is_some_and(|size| size > 8 * 1024 * 1024) {
        return parallel_download(
            client,
            url,
            downloads,
            name,
            size.unwrap_or_default(),
            connections,
        )
        .await;
    }
    single_download(client, url, downloads, name).await
}

async fn single_download(
    client: reqwest::Client,
    url: reqwest::Url,
    downloads: PathBuf,
    name: String,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let part = downloads.join(format!("{name}.part"));
    let mut offset = fs::metadata(&part)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if offset > 0 {
        println!("Resuming from {}...", crate::human_bytes(offset));
    }
    let mut request = client.get(url);
    if offset > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
    }
    let mut response = request.send().await?;
    if response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        fs::remove_file(&part).ok();
        offset = 0;
        response = client.get(response.url().clone()).send().await?;
    }
    let append = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let mut options = tokio::fs::OpenOptions::new();
    options.create(true).write(true);
    if append {
        options.append(true);
    } else {
        options.truncate(true);
    }
    let mut file = options.open(&part).await?;
    use tokio::io::AsyncWriteExt;
    let mut stream = response.bytes_stream();
    let mut received = 0u64;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        file.write_all(&bytes).await?;
        received += bytes.len() as u64;
    }
    file.flush().await?;
    drop(file);
    let final_path = unique_path(&downloads, &name);
    fs::rename(&part, &final_path)?;
    println!(
        "Downloaded {} ({}).",
        final_path.file_name().unwrap_or_default().to_string_lossy(),
        crate::human_bytes(offset + received)
    );
    println!("Saved to: {}", final_path.display());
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
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let part = downloads.join(format!("{name}.part"));
    let state_path = downloads.join(format!("{name}.part.state"));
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
        workers.push(tokio::spawn(async move {
            let range = format!("bytes={start}-{}", end.saturating_sub(1));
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
            let offset = start;
            let mut stream = response.bytes_stream();
            let mut position = offset;
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(part)?;
            while let Some(chunk) = stream.next().await {
                use std::io::{Seek, SeekFrom, Write};
                let chunk = chunk.map_err(io::Error::other)?;
                file.seek(SeekFrom::Start(position))?;
                file.write_all(&chunk)?;
                position += chunk.len() as u64;
            }
            Ok::<(), io::Error>(())
        }));
    }
    let mut failed = false;
    for worker in workers {
        if worker.await.is_err() {
            failed = true;
        }
    }
    if failed {
        let state = throw_core::protocol::PullState {
            size: size as i64,
            modified: String::new(),
            segments: (0..count)
                .map(|index| {
                    let start = index as i64 * (size / count as u64) as i64;
                    let end = if index + 1 == count {
                        size as i64
                    } else {
                        start + (size / count as u64) as i64
                    };
                    [start, end, 0]
                })
                .collect(),
        };
        fs::write(state_path, serde_json::to_vec(&state)?)?;
    } else {
        fs::remove_file(state_path).ok();
    }
    if failed {
        return Err(io::Error::other("one or more parallel ranges failed").into());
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
    println!(
        "Downloaded {} ({}).",
        final_path.file_name().unwrap_or_default().to_string_lossy(),
        crate::human_bytes(size)
    );
    println!("Saved to: {}", final_path.display());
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
