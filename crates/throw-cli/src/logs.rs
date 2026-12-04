use super::paths::app_dir;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::{collections::VecDeque, io};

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
    serde_json::to_writer(&mut file, &entry).map_err(io::Error::other)?;
    writeln!(file)?;
    Ok(())
}

pub fn read_entries(limit: Option<usize>) -> std::io::Result<Vec<LogEntry>> {
    let path = log_file()?;
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    if limit == Some(0) {
        return Ok(Vec::new());
    }
    let mut entries = VecDeque::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if let Ok(entry) = serde_json::from_str(&line) {
            if limit.is_some_and(|limit| entries.len() == limit) {
                entries.pop_front();
            }
            entries.push_back(entry);
        }
    }
    Ok(entries.into_iter().collect())
}
