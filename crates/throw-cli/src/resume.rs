use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const PARALLEL_SEGMENT_SIZE: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Validator {
    ETag(String),
    LastModified(String),
}

impl Validator {
    pub fn from_headers(headers: &reqwest::header::HeaderMap) -> Option<Self> {
        if let Some(value) = headers
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.trim_start().starts_with("W/"))
        {
            return Some(Self::ETag(value.to_owned()));
        }
        headers
            .get(reqwest::header::LAST_MODIFIED)
            .and_then(|value| value.to_str().ok())
            .map(|value| Self::LastModified(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::ETag(value) | Self::LastModified(value) => value,
        }
    }

    pub fn matches_headers(&self, headers: &reqwest::header::HeaderMap) -> bool {
        let header = match self {
            Self::ETag(_) => reqwest::header::ETAG,
            Self::LastModified(_) => reqwest::header::LAST_MODIFIED,
        };
        headers.get(header).and_then(|value| value.to_str().ok()) == Some(self.as_str())
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DownloadState {
    Single {
        url: String,
        size: Option<u64>,
        validator: Option<Validator>,
    },
    Parallel {
        url: String,
        size: u64,
        validator: Option<Validator>,
        segment_size: u64,
        completed: Vec<bool>,
    },
}

#[derive(Clone, Debug)]
pub struct TransferPaths {
    pub part: PathBuf,
    pub state: PathBuf,
    pub lock: PathBuf,
}

impl TransferPaths {
    pub fn new(downloads: &Path, url: &reqwest::Url) -> Self {
        let digest = Sha256::digest(url.as_str().as_bytes());
        let key = format!("{digest:x}");
        Self {
            part: downloads.join(format!(".throw-{key}.part")),
            state: downloads.join(format!(".throw-{key}.state")),
            lock: downloads.join(format!(".throw-{key}.lock")),
        }
    }
}

#[derive(Debug)]
pub struct DownloadLock(File);

impl DownloadLock {
    pub fn acquire(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        file.try_lock_exclusive().map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                io::Error::other("a download for this link is already in progress")
            } else {
                error
            }
        })?;
        Ok(Self(file))
    }
}

impl Drop for DownloadLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

pub fn load_state(path: &Path) -> io::Result<Option<DownloadState>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    serde_json::from_reader(file)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub fn save_state(path: &Path, state: &DownloadState) -> io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    let result = serde_json::to_writer(&mut file, state)
        .map_err(io::Error::other)
        .and_then(|()| file.write_all(b"\n"))
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    #[cfg(windows)]
    if path.exists() {
        fs::remove_file(path)?;
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error);
    }
    Ok(())
}

pub fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{DownloadLock, DownloadState, TransferPaths, Validator, load_state, save_state};
    use std::{fs, io, path::Path};

    #[test]
    fn prefers_strong_etags_and_ignores_weak_etags() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::ETAG, "W/\"weak\"".parse().unwrap());
        headers.insert(
            reqwest::header::LAST_MODIFIED,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        assert_eq!(
            Validator::from_headers(&headers),
            Some(Validator::LastModified(
                "Wed, 21 Oct 2015 07:28:00 GMT".to_owned()
            ))
        );
        headers.insert(reqwest::header::ETAG, "\"strong\"".parse().unwrap());
        assert_eq!(
            Validator::from_headers(&headers),
            Some(Validator::ETag("\"strong\"".to_owned()))
        );
    }

    #[test]
    fn persists_parallel_completion_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("download.state");
        let state = DownloadState::Parallel {
            url: "http://example.test/file".to_owned(),
            size: 12,
            validator: Some(Validator::ETag("\"v1\"".to_owned())),
            segment_size: 4,
            completed: vec![true, false, true],
        };
        save_state(&path, &state).unwrap();
        assert_eq!(load_state(&path).unwrap(), Some(state));
    }

    #[test]
    fn transfer_state_paths_are_url_scoped() {
        let directory = tempfile::tempdir().unwrap();
        let first = reqwest::Url::parse("http://example.test/file?a=1").unwrap();
        let same = reqwest::Url::parse("http://example.test/file?a=1").unwrap();
        let different = reqwest::Url::parse("http://example.test/file?a=2").unwrap();
        assert_eq!(
            TransferPaths::new(directory.path(), &first).part,
            TransferPaths::new(directory.path(), &same).part
        );
        assert_ne!(
            TransferPaths::new(directory.path(), &first).part,
            TransferPaths::new(directory.path(), &different).part
        );
    }

    #[test]
    fn download_lock_rejects_a_second_owner() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("download.lock");
        let _lock = DownloadLock::acquire(&path).unwrap();
        let error = DownloadLock::acquire(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Other);
        assert_eq!(
            error.to_string(),
            "a download for this link is already in progress"
        );
    }

    #[test]
    fn corrupt_state_is_reported_as_invalid_data() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("download.state");
        fs::write(&path, b"{").unwrap();
        assert_eq!(
            load_state(Path::new(&path)).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
