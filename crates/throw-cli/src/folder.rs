use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

pub fn zip_name(folder: &Path) -> String {
    format!(
        "{}.zip",
        folder.file_name().unwrap_or_default().to_string_lossy()
    )
}

pub fn zip_folder(folder: &Path, destination: &Path) -> std::io::Result<(u64, u64)> {
    let file = File::create(destination)?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let root = folder.file_name().unwrap_or_default().to_string_lossy();
    let mut files = 0u64;
    let mut bytes = 0u64;
    for entry in walkdir(folder)? {
        let relative = entry.strip_prefix(folder).unwrap_or(&entry);
        let name = if relative.as_os_str().is_empty() {
            format!("{root}/")
        } else {
            format!("{root}/{}", relative.to_string_lossy().replace('\\', "/"))
        };
        if entry.is_dir() {
            zip.add_directory(name, SimpleFileOptions::default())?;
            continue;
        }
        if entry.is_file() {
            zip.start_file(name, SimpleFileOptions::default())?;
            let mut input = File::open(&entry)?;
            let copied = std::io::copy(&mut input, &mut zip)?;
            bytes += copied;
            files += 1;
        }
    }
    zip.finish()?;
    Ok((files, bytes))
}

fn walkdir(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    fn visit(path: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        out.push(path.to_owned());
        if path.is_dir() {
            for entry in std::fs::read_dir(path)? {
                visit(&entry?.path(), out)?;
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(folder, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_zip_with_nested_files() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        std::fs::create_dir(source.path().join("sub")).unwrap();
        std::fs::write(source.path().join("sub/file.txt"), b"hello").unwrap();
        let output = destination.path().join("folder.zip");
        let (files, bytes) = zip_folder(source.path(), &output).unwrap();
        assert_eq!(files, 1);
        assert_eq!(bytes, 5);
        assert!(output.is_file());
    }
}
