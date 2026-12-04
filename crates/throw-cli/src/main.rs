use axum::{
    Router,
    body::Body,
    extract::{OriginalUri, State},
    http::{
        HeaderMap, HeaderValue, Method, StatusCode,
        header::{
            ALLOW, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
            IF_RANGE, RANGE,
        },
    },
    response::Response,
    routing::get,
};
use clap::{Parser, Subcommand};
use futures_util::StreamExt;
use std::{
    fs,
    io::IsTerminal,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use throw_core::naming::safe_file_name;
use throw_core::protocol::{DEFAULT_DURATION_SECONDS, DEFAULT_PORT};
use tokio::net::TcpListener;

mod folder;
mod logs;
mod paths;
mod pull;
mod resume;
mod ui;
mod updater;

#[derive(Debug, Parser)]
#[command(
    name = "throw",
    disable_version_flag = true,
    about = "Share files over your local network"
)]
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

    #[arg(short = 'v', long = "version")]
    show_version: bool,

    #[arg(value_name = "FILE_OR_FOLDER")]
    path: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    Pull(PullArgs),
    Stream(PullArgs),
    Logs(LogsArgs),
    Update(UpdateArgs),
}

#[derive(Debug, clap::Args)]
struct LogsArgs {
    #[arg(short = 'n', default_value_t = 20)]
    count: usize,
    #[arg(long)]
    path: bool,
    #[arg(long)]
    clear: bool,
}

#[derive(Debug, clap::Args)]
struct UpdateArgs {
    #[arg(long)]
    check: bool,
    #[arg(short = 'y')]
    yes: bool,
}

#[derive(Debug, clap::Args)]
struct PullArgs {
    #[arg(short = 'c', default_value_t = 4)]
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
    progress: ui::TransferProgress,
}

struct TemporaryDirectory(PathBuf);

impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    if cli.show_version {
        println!("throw version {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    match cli.command {
        Some(Command::Pull(args)) | Some(Command::Stream(args)) => {
            return run_pull(args).await;
        }
        Some(Command::Logs(args)) => {
            if args.path {
                println!("{}", logs::log_file()?.display());
            } else if args.clear {
                fs::write(logs::log_file()?, "")?;
                println!("Log cleared.");
            } else {
                for entry in logs::read_entries(Some(args.count))? {
                    println!(
                        "{}  {}  {}  {}",
                        entry.time.format("%Y-%m-%d %H:%M:%S"),
                        entry.event,
                        entry.file,
                        entry.status.unwrap_or_default()
                    );
                }
            }
            return Ok(());
        }
        Some(Command::Update(args)) => {
            updater::run(args.check, args.yes).await?;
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
    let absolute = fs::canonicalize(&path)?;
    let info = fs::metadata(&absolute)?;
    let mut zip_cleanup: Option<TemporaryDirectory> = None;
    let absolute = if info.is_dir() {
        if !cli.assume_yes {
            if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                eprintln!("Error: use -y to share a folder in non-interactive mode.");
                std::process::exit(2);
            }
            print!("Zip and share folder {}? [Y/n] ", absolute.display());
            use std::io::Write;
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !matches!(
                answer.trim().to_ascii_lowercase().as_str(),
                "" | "y" | "yes"
            ) {
                println!("Cancelled.");
                return Ok(());
            }
        }
        let temp = paths::app_dir("temp")?;
        let work = temp.join(format!("share-{}-", std::process::id()));
        fs::create_dir_all(&work)?;
        let zip_path = work.join(folder::zip_name(&absolute));
        zip_cleanup = Some(TemporaryDirectory(work));
        let (files, bytes) = folder::zip_folder(&absolute, &zip_path)?;
        println!("Zipped {} file(s), {}.", files, crate::human_bytes(bytes));
        zip_path
    } else {
        absolute
    };
    let metadata = fs::metadata(&absolute)?;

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
    let mut used_fallback_port = false;
    let listener = match TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], cli.port))).await {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            used_fallback_port = true;
            TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], 0))).await?
        }
        Err(error) => return Err(error.into()),
    };
    let actual_port = listener.local_addr()?.port();
    let ip = local_ip_address::local_ip().map_err(|error| {
        std::io::Error::other(format!("could not determine local IP address: {error}"))
    })?;
    let link = format!("http://{}:{actual_port}{url_path}", format_url_host(ip));
    let duration = Duration::from_secs(cli.duration);
    let expires_at = std::time::Instant::now() + duration;
    let progress =
        ui::TransferProgress::sharing(name.clone(), link.clone(), metadata.len(), duration);
    let state = ShareState {
        path: Arc::new(absolute),
        name: Arc::from(name.as_str()),
        size: metadata.len(),
        expires_at,
        url_path,
        progress: progress.clone(),
    };
    let show_tui = !cli.quiet && std::io::stdout().is_terminal();
    if !show_tui {
        if used_fallback_port {
            println!("Port {} is busy, picking a free port instead...", cli.port);
        }
        println!(
            "Sharing {} ({}) for {}s.",
            state.name,
            human_bytes(state.size),
            cli.duration
        );
        println!("Download it from another device on the same network with:");
        println!("  throw pull {link}");
        println!("  curl -o \"{}\" {link}", state.name);
        println!("  or open in a browser: {link}");
        println!("Press Ctrl+C to stop sharing early.");
    }
    let _ = logs::write_entry(logs::LogEntry {
        time: chrono::Utc::now(),
        event: "share".into(),
        file: state.name.to_string(),
        path: Some(state.path.display().to_string()),
        client: None,
        bytes: state.size,
        status: Some(format!("for {}s", cli.duration)),
    });

    let app = Router::new()
        .fallback(handle_request)
        .route("/", get(handle_request))
        .with_state(state.clone());

    let server = axum::serve(listener, app);
    let shutdown = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(expires_at)) => {}
        }
        drop(zip_cleanup);
    };

    let server_task = async move {
        tokio::select! {
            result = server => result?,
            _ = shutdown => {}
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    ui::run(progress, show_tui, server_task).await?;
    println!("Done.");
    Ok(())
}

async fn run_pull(args: PullArgs) -> Result<(), Box<dyn std::error::Error>> {
    let path = pull::download(args.link, args.connections).await?;
    println!("Saved to: {}", path.display());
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

fn format_url_host(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    }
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

    let file = match tokio::fs::File::open(state.path.as_ref()).await {
        Ok(file) => file,
        Err(_) => {
            return text_response(
                StatusCode::NOT_FOUND,
                "The shared file is no longer available.",
            );
        }
    };
    let file_metadata = match file.metadata().await {
        Ok(metadata) => metadata,
        Err(_) => {
            return text_response(
                StatusCode::NOT_FOUND,
                "The shared file is no longer available.",
            );
        }
    };
    let size = file_metadata.len();
    let etag = file_etag(&file_metadata);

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
    if let Some(value) = etag
        .as_deref()
        .and_then(|value| HeaderValue::from_str(value).ok())
    {
        response.headers_mut().insert(ETAG, value);
    }

    if method == Method::HEAD {
        response.headers_mut().insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&size.to_string()).unwrap(),
        );
        *response.status_mut() = StatusCode::OK;
        return response;
    }

    let requested_range = headers.get(RANGE).and_then(|value| value.to_str().ok());
    let if_range_matches = headers.get(IF_RANGE).is_none_or(|value| {
        value
            .to_str()
            .ok()
            .zip(etag.as_deref())
            .is_some_and(|(if_range, etag)| if_range == etag)
    });
    let range = if_range_matches.then_some(requested_range).flatten();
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

    let mut file = file;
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
    let progress = state.progress.clone();
    let active = progress.begin_transfer();
    let stream = tokio_util::io::ReaderStream::with_capacity(file.take(length), 64 * 1024).map(
        move |chunk| {
            if let Ok(bytes) = &chunk {
                progress.add_bytes(bytes.len() as u64);
            }
            let _active = &active;
            chunk
        },
    );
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

fn file_etag(metadata: &std::fs::Metadata) -> Option<String> {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())?
        .as_nanos();
    Some(format!("\"{:x}-{:x}\"", metadata.len(), modified))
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

    #[test]
    fn formats_ipv6_hosts_for_urls() {
        assert_eq!(
            super::format_url_host("192.0.2.1".parse().unwrap()),
            "192.0.2.1"
        );
        assert_eq!(
            super::format_url_host("2001:db8::1".parse().unwrap()),
            "[2001:db8::1]"
        );
    }
}
