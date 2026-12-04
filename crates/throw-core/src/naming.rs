use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub fn safe_file_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name: String = name
        .chars()
        .map(|ch| {
            if ch < '\u{20}' || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim().trim_end_matches([' ', '.']);
    let name = if name.is_empty() || name == "." || name == ".." {
        "download"
    } else {
        name
    };

    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let base = dir.join(name);
    if !base.exists() {
        return base;
    }

    let path = Path::new(name);
    let stem = path.file_stem().and_then(OsStr::to_str).unwrap_or(name);
    let ext = path.extension().and_then(OsStr::to_str).unwrap_or("");
    for index in 1.. {
        let suffixed = if ext.is_empty() {
            format!("{stem} ({index})")
        } else {
            format!("{stem} ({index}).{ext}")
        };
        let candidate = dir.join(suffixed);
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn sanitizes_paths_and_reserved_names() {
        assert_eq!(safe_file_name("../bad:file?.txt"), "bad_file_.txt");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("CON.backup.txt"), "_CON.backup.txt");
    }

    #[test]
    fn unique_paths_preserve_extension() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("report.pdf"), []).unwrap();
        assert_eq!(
            unique_path(dir.path(), "report.pdf"),
            dir.path().join("report (1).pdf")
        );
    }
}
