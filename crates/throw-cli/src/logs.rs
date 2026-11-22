use super::paths::app_dir;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

#[derive(Debug, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: DateTime<Utc>,
    pub event: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub status: Option<String>,
}

pub fn log_file() -> std::io::Result<PathBuf> {
    Ok(app_dir("logs")?.join("throw.log"))
}

pub fn write_entry(entry: LogEntry) -> std::io::Result<()> {
    let path = log_file()?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{}", serde_json::to_string(&entry).unwrap())?;
    Ok(())
}

pub fn read_entries(limit: Option<usize>) -> std::io::Result<Vec<LogEntry>> {
    let path = log_file()?;
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut entries = Vec::new();
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        if let Ok(entry) = serde_json::from_str(&line) {
            entries.push(entry);
        }
    }
    if let Some(limit) = limit {
        if entries.len() > limit {
            entries.drain(..entries.len() - limit);
        }
    }
    Ok(entries)
}
