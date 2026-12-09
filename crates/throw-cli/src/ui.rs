use crossterm::{
    cursor::{Hide, Show},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Gauge, Paragraph, Wrap},
};
use std::{
    error::Error,
    future::Future,
    io::{self, IsTerminal, Stdout},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct TransferProgress {
    name: Arc<str>,
    detail: Arc<str>,
    total: Arc<AtomicU64>,
    transferred: Arc<AtomicU64>,
    completed: Arc<AtomicU64>,
    initial: Arc<AtomicU64>,
    active: Arc<AtomicUsize>,
    started_at: Instant,
    expires_at: Option<Instant>,
    duration: Option<Duration>,
}

impl TransferProgress {
    pub fn sharing(
        name: impl Into<Arc<str>>,
        link: impl Into<Arc<str>>,
        total: u64,
        duration: Duration,
    ) -> Self {
        let started_at = Instant::now();
        Self {
            name: name.into(),
            detail: link.into(),
            total: Arc::new(AtomicU64::new(total)),
            transferred: Arc::default(),
            completed: Arc::default(),
            initial: Arc::default(),
            active: Arc::default(),
            started_at,
            expires_at: Some(started_at + duration),
            duration: Some(duration),
        }
    }

    pub fn receiving(
        name: impl Into<Arc<str>>,
        link: impl Into<Arc<str>>,
        total: Option<u64>,
    ) -> Self {
        Self {
            name: name.into(),
            detail: link.into(),
            total: Arc::new(AtomicU64::new(total.unwrap_or(u64::MAX))),
            transferred: Arc::default(),
            completed: Arc::default(),
            initial: Arc::default(),
            active: Arc::default(),
            started_at: Instant::now(),
            expires_at: None,
            duration: None,
        }
    }

    pub fn set_transferred(&self, bytes: u64) {
        self.transferred.store(bytes, Ordering::Relaxed);
        self.completed.store(bytes, Ordering::Relaxed);
        self.initial.store(bytes, Ordering::Relaxed);
    }

    pub fn add_bytes(&self, bytes: u64) {
        self.transferred.fetch_add(bytes, Ordering::Relaxed);
        self.completed.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn add_network_bytes(&self, bytes: u64) {
        self.transferred.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn add_completed(&self, bytes: u64) {
        self.completed.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn set_total(&self, total: Option<u64>) {
        self.total
            .store(total.unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    pub fn begin_transfer(&self) -> ActiveTransfer {
        self.active.fetch_add(1, Ordering::Relaxed);
        ActiveTransfer(self.active.clone())
    }
}

pub struct ActiveTransfer(Arc<AtomicUsize>);

impl Drop for ActiveTransfer {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

pub async fn run<T, F>(
    progress: TransferProgress,
    enabled: bool,
    task: F,
) -> Result<T, Box<dyn Error>>
where
    F: Future<Output = Result<T, Box<dyn Error>>>,
{
    if !enabled || !io::stdout().is_terminal() {
        return task.await;
    }

    let mut session = TerminalSession::new()?;
    let mut ticker = tokio::time::interval(Duration::from_millis(150));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(task);

    let result = loop {
        if let Err(error) = session.draw(&progress) {
            break Err(Box::new(error) as Box<dyn Error>);
        }
        tokio::select! {
            result = &mut task => break result,
            _ = ticker.tick() => {}
        }
    };

    match (result, session.restore()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error.into()),
    }
}

struct TerminalSession {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    restored: bool,
}

impl TerminalSession {
    fn new() -> io::Result<Self> {
        let mut stdout = io::stdout();
        execute!(&mut stdout, EnterAlternateScreen, Hide)?;
        let terminal = match Terminal::new(CrosstermBackend::new(stdout)) {
            Ok(terminal) => terminal,
            Err(error) => {
                let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
                return Err(error);
            }
        };
        Ok(Self {
            terminal,
            restored: false,
        })
    }

    fn draw(&mut self, progress: &TransferProgress) -> io::Result<()> {
        let elapsed = progress.started_at.elapsed().as_secs_f64().max(0.001);
        let transferred = progress.transferred.load(Ordering::Relaxed);
        let completed = progress.completed.load(Ordering::Relaxed);
        let total = match progress.total.load(Ordering::Relaxed) {
            u64::MAX => None,
            total => Some(total),
        };
        let initial = progress.initial.load(Ordering::Relaxed);
        let rate = transferred.saturating_sub(initial) as f64 / elapsed;
        let is_sending = progress.expires_at.is_some();

        self.terminal.draw(|frame| {
            let area = frame.area();
            let block = Block::default()
                .title(if is_sending {
                    " Throw - Sending "
                } else {
                    " Throw - Receiving "
                })
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan));
            let content = block.inner(area);
            frame.render_widget(block, area);

            let rows = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(2),
                    Constraint::Length(2),
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Length(3),
                    Constraint::Min(1),
                ])
                .split(content);

            frame.render_widget(
                Paragraph::new(Span::styled(
                    progress.name.as_ref(),
                    Style::default()
                        .fg(Color::White)
                        .add_modifier(Modifier::BOLD),
                )),
                rows[0],
            );
            frame.render_widget(
                Paragraph::new(Line::from(progress.detail.as_ref())).wrap(Wrap { trim: true }),
                rows[1],
            );

            let total_label = total
                .map(crate::human_bytes)
                .unwrap_or_else(|| "unknown".to_owned());
            let transfer_summary = if is_sending {
                format!("Sent: {}", crate::human_bytes(completed))
            } else {
                format!(
                    "Complete: {}    Received: {}",
                    crate::human_bytes(completed),
                    crate::human_bytes(transferred)
                )
            };
            frame.render_widget(
                Paragraph::new(format!("File size: {total_label}    {transfer_summary}")),
                rows[2],
            );
            frame.render_widget(
                Paragraph::new(format!(
                    "Speed: {}/s    Active connections: {}",
                    crate::human_bytes(rate as u64),
                    progress.active.load(Ordering::Relaxed)
                )),
                rows[3],
            );

            let (ratio, label) = if let (Some(deadline), Some(duration)) =
                (progress.expires_at, progress.duration)
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let ratio = if duration.is_zero() {
                    0.0
                } else {
                    (remaining.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0)
                };
                (
                    ratio,
                    format!("Share expires in {}", format_duration(remaining)),
                )
            } else {
                let ratio = total
                    .filter(|total| *total > 0)
                    .map(|total| (completed as f64 / total as f64).clamp(0.0, 1.0))
                    .unwrap_or(0.0);
                let percent = (ratio * 100.0).round() as u8;
                let eta = if rate > 0.0 {
                    total.map_or_else(
                        || "unknown".to_owned(),
                        |total| format_seconds(total.saturating_sub(completed) as f64 / rate),
                    )
                } else {
                    "calculating".to_owned()
                };
                (ratio, format!("{percent}% - ETA {eta}"))
            };
            frame.render_widget(
                Gauge::default()
                    .block(Block::default().borders(Borders::ALL))
                    .gauge_style(Style::default().fg(Color::Green))
                    .ratio(ratio)
                    .label(label),
                rows[4],
            );
            frame.render_widget(
                Paragraph::new("Press Ctrl+C to stop").style(Style::default().fg(Color::DarkGray)),
                rows[5],
            );
        })?;
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        let result = execute!(self.terminal.backend_mut(), LeaveAlternateScreen, Show);
        if result.is_ok() {
            self.restored = true;
        }
        result
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn format_seconds(seconds: f64) -> String {
    if !seconds.is_finite() || seconds >= u64::MAX as f64 {
        return "very long".to_owned();
    }
    format_duration(Duration::from_secs(seconds.ceil().max(0.0) as u64))
}

#[cfg(test)]
mod tests {
    use super::TransferProgress;
    use std::time::Duration;

    #[test]
    fn tracks_bytes_and_active_transfers() {
        let progress =
            TransferProgress::receiving("file.bin", "http://example/file.bin", Some(100));
        progress.set_transferred(20);
        progress.add_bytes(5);
        assert_eq!(
            progress
                .transferred
                .load(std::sync::atomic::Ordering::Relaxed),
            25
        );
        progress.add_network_bytes(10);
        progress.add_completed(4);
        assert_eq!(
            progress
                .transferred
                .load(std::sync::atomic::Ordering::Relaxed),
            35
        );
        assert_eq!(
            progress
                .completed
                .load(std::sync::atomic::Ordering::Relaxed),
            29
        );
        {
            let _active = progress.begin_transfer();
            assert_eq!(
                progress.active.load(std::sync::atomic::Ordering::Relaxed),
                1
            );
        }
        assert_eq!(
            progress.active.load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(
            TransferProgress::sharing("file.bin", "url", 1, Duration::from_secs(5))
                .expires_at
                .is_some()
        );
    }
}
