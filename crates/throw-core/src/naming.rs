use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
};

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

pub fn move_to_unique_path(source: &Path, dir: &Path, name: &str) -> io::Result<PathBuf> {
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|part| part.to_str())
        .unwrap_or(name);
    let ext = path
        .extension()
        .and_then(|part| part.to_str())
        .unwrap_or("");
    for index in 0u64.. {
        let candidate_name = match (index, ext.is_empty()) {
            (0, _) => name.to_owned(),
            (_, true) => format!("{stem} ({index})"),
            (_, false) => format!("{stem} ({index}).{ext}"),
        };
        let candidate = dir.join(candidate_name);
        match fs::hard_link(source, &candidate) {
            Ok(()) => {
                if let Err(error) = fs::remove_file(source) {
                    let _ = fs::remove_file(&candidate);
                    return Err(error);
                }
                return Ok(candidate);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => match copy_to_new_path(source, &candidate) {
                Ok(()) => return Ok(candidate),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            },
        }
    }
    unreachable!()
}

fn copy_to_new_path(source: &Path, candidate: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(candidate)?;
    let result = io::copy(&mut input, &mut output).and_then(|_| output.sync_all());
    drop(output);
    if let Err(error) = result {
        let _ = fs::remove_file(candidate);
        return Err(error);
    }
    if let Err(error) = fs::remove_file(source) {
        let _ = fs::remove_file(candidate);
        return Err(error);
    }
    Ok(())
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
    fn finalizes_to_a_unique_path_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("download.part");
        fs::write(&source, b"new data").unwrap();
        fs::write(dir.path().join("report.pdf"), b"existing").unwrap();
        assert_eq!(
            move_to_unique_path(&source, dir.path(), "report.pdf").unwrap(),
            dir.path().join("report (1).pdf")
        );
        assert_eq!(
            fs::read(dir.path().join("report.pdf")).unwrap(),
            b"existing"
        );
        assert_eq!(
            fs::read(dir.path().join("report (1).pdf")).unwrap(),
            b"new data"
        );
        assert!(!source.exists());
    }

    #[test]
    fn concurrent_finalization_never_overwrites_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.part");
        let second = dir.path().join("second.part");
        fs::write(&first, b"first").unwrap();
        fs::write(&second, b"second").unwrap();
        let directory = dir.path().to_path_buf();
        let first_directory = directory.clone();
        let first_thread = std::thread::spawn(move || {
            move_to_unique_path(&first, &first_directory, "report.pdf").unwrap()
        });
        let second_thread = std::thread::spawn(move || {
            move_to_unique_path(&second, &directory, "report.pdf").unwrap()
        });
        let first_path = first_thread.join().unwrap();
        let second_path = second_thread.join().unwrap();
        assert_ne!(first_path, second_path);
        let contents = [
            fs::read(first_path).unwrap(),
            fs::read(second_path).unwrap(),
        ];
        assert!(contents.contains(&b"first".to_vec()));
        assert!(contents.contains(&b"second".to_vec()));
    }
}
