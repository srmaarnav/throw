use axum::{
    Router,
    body::Body,
    extract::{OriginalUri, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{ALLOW, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE},
    },
    response::Response,
    routing::get,
};
use clap::{Parser, Subcommand};
use futures_util::StreamExt;
use std::{
    fs, io,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use throw_core::naming::{safe_file_name, unique_path};
use throw_core::protocol::{DEFAULT_DURATION_SECONDS, DEFAULT_PORT};
use tokio::net::TcpListener;

#[derive(Debug, Parser)]
#[command(name = "throw", version, about = "Share files over your local network")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[arg(short = 't', default_value_t = DEFAULT_DURATION_SECONDS)]
    duration: u64,

    #[arg(short = 'p', default_value_t = DEFAULT_PORT)]
    port: u16,

    #[arg(short = 'q')]
    quiet: bool,

    #[arg(short = 'y')]
    assume_yes: bool,

    #[arg(value_name = "FILE_OR_FOLDER")]
    path: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Pull(PullArgs),
    Stream(PullArgs),
    Logs,
    Update,
}

#[derive(Debug, clap::Args)]
struct PullArgs {
    #[arg(short = 'c', default_value_t = 1)]
    connections: usize,

    #[arg(value_name = "LINK")]
    link: String,
}

#[derive(Clone)]
struct ShareState {
    path: Arc<PathBuf>,
    name: Arc<str>,
    size: u64,
    expires_at: std::time::Instant,
    url_path: Arc<str>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Pull(args)) | Some(Command::Stream(args)) => {
            return run_pull(args).await;
        }
        Some(Command::Logs) => {
            println!("throw logs is planned for a later slice");
            return Ok(());
        }
        Some(Command::Update) => {
            println!("throw update is planned for a later slice");
            return Ok(());
        }
        None => {}
    }

    let path = match cli.path {
        Some(path) => path,
        None => {
            eprintln!("Error: no file given. Usage: throw [-t seconds] <file>");
            std::process::exit(2);
        }
    };
    if cli.duration == 0 {
        eprintln!("Error: -t must be a positive number of seconds.");
        std::process::exit(2);
    }
    if path.is_dir() {
        eprintln!("Error: folder sharing is planned for a later slice.");
        std::process::exit(2);
    }

    let absolute = fs::canonicalize(&path)?;
    let metadata = fs::metadata(&absolute)?;
    let mut file = std::fs::File::open(&absolute)?;
    let mut read_probe = [0u8; 1];
    use std::io::Read;
    let _ = file.read(&mut read_probe);

    let name = absolute
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("download")
        .to_owned();
    let hostname = hostname::get()
        .ok()
        .and_then(|value| value.into_string().ok())
        .unwrap_or_else(|| "throw".to_owned());
    let url_path: Arc<str> = Arc::from(format!(
        "/{}/download/{}",
        throw_core::protocol::percent_encode_path_segment(&hostname),
        throw_core::protocol::percent_encode_path_segment(&name)
    ));
    let state = ShareState {
        path: Arc::new(absolute),
        name: Arc::from(name.as_str()),
        size: metadata.len(),
        expires_at: std::time::Instant::now() + Duration::from_secs(cli.duration),
        url_path,
    };

    let listener = match TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], cli.port))).await {
        Ok(listener) => listener,
        Err(_) => {
            println!("Port {} is busy, picking a free port instead...", cli.port);
            TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0))).await?
        }
    };
    let actual_port = listener.local_addr()?.port();
    let ip = local_ip_address::local_ip().unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let link = format!("http://{ip}:{actual_port}{}", state.url_path);

    println!(
        "Sharing {} ({}) for {}.",
        state.name,
        human_bytes(state.size),
        Duration::from_secs(cli.duration).as_secs().to_string() + "s"
    );
    println!("Download it from another device on the same network with:");
    println!("  throw pull {link}");
    println!("  curl -o \"{}\" {link}", state.name);
    println!("  or open in a browser: {link}");
    println!("Press Ctrl+C to stop sharing early.");

    let app = Router::new()
        .fallback(handle_request)
        .route("/", get(handle_request))
        .with_state(state.clone());

    let server = axum::serve(listener, app);
    let shutdown = async {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = tokio::time::sleep_until(
                tokio::time::Instant::now() + Duration::from_secs(cli.duration)
            ) => {}
        }
    };

    tokio::select! {
        result = server => {
            result?;
        }
        _ = shutdown => {}
    }
    println!("Done.");
    Ok(())
}

async fn run_pull(args: PullArgs) -> Result<(), Box<dyn std::error::Error>> {
    if !(1..=16).contains(&args.connections) {
        eprintln!("Error: -c must be between 1 and 16.");
        std::process::exit(2);
    }

    let mut link = args.link.trim().to_owned();
    if !link.contains("://") {
        link = format!("http://{link}");
    }
    let url = reqwest::Url::parse(&link)
        .map_err(|_| io::Error::other("that does not look like a throw link"))?;

    let downloads = dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("throw")
        .join("downloads");
    fs::create_dir_all(&downloads)?;

    let fallback_name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|name| !name.is_empty())
        .unwrap_or("download");
    let fallback_name = safe_file_name(fallback_name);
    let client = reqwest::Client::builder()
        .user_agent(format!("throw/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let mut name = fallback_name.clone();
    let head = client.head(url.clone()).send().await?;
    if !head.status().is_success() {
        return Err(io::Error::other(format!(
            "the sender refused the download: {}",
            head.status()
        ))
        .into());
    }
    if let Some(disposition) = head.headers().get(reqwest::header::CONTENT_DISPOSITION) {
        if let Some(sender_name) = disposition_name(disposition.to_str().ok()) {
            name = sender_name;
        }
    }

    let part = downloads.join(format!("{name}.part"));
    let mut offset = fs::metadata(&part)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    if offset > 0 {
        println!("Resuming from {}...", human_bytes(offset));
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

    let status = response.status();
    let append = status == reqwest::StatusCode::PARTIAL_CONTENT;
    if status != reqwest::StatusCode::OK && status != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(io::Error::other(format!("the sender refused the download: {status}")).into());
    }
    if append {
        if let Some(range) = response.headers().get(reqwest::header::CONTENT_RANGE) {
            let range = range.to_str().unwrap_or("");
            if !range.starts_with(&format!("bytes {offset}-")) {
                fs::remove_file(&part).ok();
                return Err(io::Error::other(
                    "the sender returned an unexpected byte range; run the command again",
                )
                .into());
            }
        }
    }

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
    loop {
        tokio::select! {
            chunk = stream.next() => {
                match chunk {
                    Some(Ok(bytes)) => {
                        use tokio::io::AsyncWriteExt;
                        file.write_all(&bytes).await?;
                        received += bytes.len() as u64;
                    }
                    Some(Err(error)) => {
                        return Err(io::Error::other(format!("download interrupted: {error}")).into());
                    }
                    None => break,
                }
            }
            _ = tokio::signal::ctrl_c() => {
                file.flush().await?;
                println!("\nStopped. {} saved so far; run the same command again to resume.",
                    human_bytes(offset + received));
                std::process::exit(130);
            }
        }
    }
    file.flush().await?;
    drop(file);

    let final_path = unique_path(&downloads, &name);
    fs::rename(&part, &final_path)?;
    println!(
        "Downloaded {} ({}).",
        final_path.file_name().unwrap_or_default().to_string_lossy(),
        human_bytes(offset + received)
    );
    println!("Saved to: {}", final_path.display());
    Ok(())
}

fn disposition_name(value: Option<&str>) -> Option<String> {
    let value = value?;
    for segment in value.split(';').skip(1) {
        let segment = segment.trim();
        if let Some(name) = segment.strip_prefix("filename=") {
            let name = name.trim().trim_matches('"');
            return Some(safe_file_name(name));
        }
        if let Some(name) = segment.strip_prefix("filename*=") {
            let name = name
                .trim()
                .trim_matches('"')
                .strip_prefix("UTF-8''")
                .unwrap_or(name);
            return Some(safe_file_name(name));
        }
    }
    None
}

async fn handle_request(
    State(state): State<ShareState>,
    OriginalUri(uri): OriginalUri,
    method: Method,
    headers: HeaderMap,
) -> Response {
    if uri.path() != state.url_path.as_ref() {
        return text_response(
            StatusCode::NOT_FOUND,
            "Not found: this link does not match any shared file.",
        );
    }
    if state.expires_at <= std::time::Instant::now() {
        return text_response(StatusCode::GONE, "This link has expired.");
    }
    if method != Method::GET && method != Method::HEAD {
        let mut response = text_response(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed.");
        response
            .headers_mut()
            .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
        return response;
    }

    let file_metadata = match fs::metadata(state.path.as_ref()) {
        Ok(metadata) => metadata,
        Err(_) => {
            return text_response(
                StatusCode::NOT_FOUND,
                "The shared file is no longer available.",
            );
        }
    };
    let size = file_metadata.len();

    let mut response = Response::new(Body::empty());
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    let disposition = format!(
        "attachment; filename=\"{}\"",
        state.name.replace(['"', '\\'], "_")
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        response.headers_mut().insert(CONTENT_DISPOSITION, value);
    }
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        axum::http::header::ACCEPT_RANGES,
        HeaderValue::from_static("bytes"),
    );

    if method == Method::HEAD {
        response.headers_mut().insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&size.to_string()).unwrap(),
        );
        *response.status_mut() = StatusCode::OK;
        return response;
    }

    let range = headers.get(RANGE).and_then(|value| value.to_str().ok());
    let (start, end) = match parse_range(range, size) {
        Ok(range) => range.unwrap_or((0, size.saturating_sub(1))),
        Err(_) => {
            let mut response =
                text_response(StatusCode::RANGE_NOT_SATISFIABLE, "Range not satisfiable.");
            response.headers_mut().insert(
                CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{size}")).unwrap(),
            );
            return response;
        }
    };
    let length = if size == 0 { 0 } else { end - start + 1 };

    let mut file = match tokio::fs::File::open(state.path.as_ref()).await {
        Ok(file) => file,
        Err(_) => {
            return text_response(
                StatusCode::NOT_FOUND,
                "The shared file is no longer available.",
            );
        }
    };
    if start > 0 {
        use tokio::io::AsyncSeekExt;
        if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return text_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not seek shared file.",
            );
        }
    }
    use tokio::io::AsyncReadExt;
    let stream = tokio_util::io::ReaderStream::new(file.take(length));
    let body = Body::from_stream(stream);
    *response.body_mut() = body;
    response.headers_mut().insert(
        CONTENT_LENGTH,
        HeaderValue::from_str(&length.to_string()).unwrap(),
    );

    if range.is_some() {
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
        response.headers_mut().insert(
            CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")).unwrap(),
        );
    } else {
        *response.status_mut() = StatusCode::OK;
    }
    response
}

fn parse_range(range: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(range) = range else {
        return Ok(None);
    };
    let value = range.strip_prefix("bytes=").ok_or(())?.trim();
    if value.is_empty() || value.contains(',') {
        return Err(());
    }
    let (first, last) = value.split_once('-').ok_or(())?;
    if first.is_empty() {
        let suffix: u64 = last.parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = size.saturating_sub(suffix);
        return if start < size {
            Ok(Some((start, size - 1)))
        } else {
            Err(())
        };
    }
    let start: u64 = first.parse().map_err(|_| ())?;
    if start >= size {
        return Err(());
    }
    let end = if last.is_empty() {
        size - 1
    } else {
        last.parse::<u64>().map_err(|_| ())?.min(size - 1)
    };
    if start > end {
        return Err(());
    }
    Ok(Some((start, end)))
}

fn text_response(status: StatusCode, text: &str) -> Response {
    let mut response = Response::new(Body::from(text.to_owned()));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn human_bytes(size: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if size == 0 {
        return "0 B".to_owned();
    }
    let exponent = ((size as f64).log(1024.0).floor() as usize).min(UNITS.len() - 1);
    let value = size as f64 / 1024_f64.powi(exponent as i32);
    format!("{value:.1} {}", UNITS[exponent])
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn parses_plain_and_suffix_ranges() {
        assert_eq!(parse_range(Some("bytes=10-19"), 100), Ok(Some((10, 19))));
        assert_eq!(parse_range(Some("bytes=90-"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Ok(Some((90, 99))));
        assert_eq!(parse_range(None, 100), Ok(None));
    }

    #[test]
    fn rejects_invalid_ranges() {
        assert_eq!(parse_range(Some("bytes=100-"), 100), Err(()));
        assert_eq!(parse_range(Some("items=0-1"), 100), Err(()));
        assert_eq!(parse_range(Some("bytes=20-10"), 100), Err(()));
    }
}
