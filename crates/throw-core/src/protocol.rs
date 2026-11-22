use serde::{Deserialize, Serialize};

pub const DEFAULT_DURATION_SECONDS: u64 = 300;
pub const DEFAULT_PORT: u16 = 8080;
pub const DEFAULT_PULL_CONNECTIONS: usize = 4;
pub const MAX_PULL_CONNECTIONS: usize = 16;
pub const MIN_SEGMENT_BYTES: i64 = 8 * 1024 * 1024;

pub fn toss_download_path(hostname: &str, filename: &str) -> String {
    format!(
        "/{}/download/{}",
        percent_encode_path_segment(hostname),
        percent_encode_path_segment(filename)
    )
}

pub fn percent_encode_path_segment(input: &str) -> String {
    let mut output = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PullState {
    pub size: i64,
    #[serde(default)]
    pub modified: String,
    pub segments: Vec<[i64; 3]>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_compatible_download_path() {
        assert_eq!(
            toss_download_path("my host", "report 1.pdf"),
            "/my%20host/download/report%201.pdf"
        );
    }

    #[test]
    fn round_trips_pull_state() {
        let state = PullState {
            size: 42,
            modified: "Mon, 14 Nov 2026".into(),
            segments: vec![[0, 21, 21], [21, 42, 0]],
        };
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<PullState>(&json).unwrap(), state);
    }
}

