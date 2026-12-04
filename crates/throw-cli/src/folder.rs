use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use throw_core::naming::safe_file_name;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

pub fn zip_name(folder: &Path) -> String {
    format!(
        "{}.zip",
        folder
            .file_name()
            .map(|name| safe_file_name(&name.to_string_lossy()))
            .unwrap_or_else(|| "folder".to_owned())
    )
}

pub fn zip_folder(folder: &Path, destination: &Path) -> std::io::Result<(u64, u64)> {
    let file = File::create(destination)?;
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let root = folder
        .file_name()
        .map(|name| safe_file_name(&name.to_string_lossy()))
        .unwrap_or_else(|| "folder".to_owned());
    let mut files = 0u64;
    let mut bytes = 0u64;
    zip.add_directory(format!("{root}/"), SimpleFileOptions::default())?;

    let mut directories = vec![std::fs::read_dir(folder)?];
    while let Some(entries) = directories.last_mut() {
        let Some(entry) = entries.next() else {
            directories.pop();
            continue;
        };
        let entry = entry?;
        let entry_path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let relative = entry_path
            .strip_prefix(folder)
            .map_err(std::io::Error::other)?;
        let name = format!("{root}/{}", relative.to_string_lossy().replace('\\', "/"));
        if file_type.is_dir() {
            zip.add_directory(format!("{name}/"), SimpleFileOptions::default())?;
            directories.push(std::fs::read_dir(entry_path)?);
        } else if file_type.is_file() {
            zip.start_file(name, SimpleFileOptions::default())?;
            let mut input = File::open(entry_path)?;
            let copied = std::io::copy(&mut input, &mut zip)?;
            bytes += copied;
            files += 1;
        }
    }
    zip.finish()?;
    Ok((files, bytes))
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

    #[cfg(unix)]
    #[test]
    fn skips_symlinks_outside_the_shared_folder() {
        use std::os::unix::fs::symlink;
        use zip::ZipArchive;

        let source = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
        symlink(outside.path(), source.path().join("outside")).unwrap();
        symlink(source.path(), source.path().join("loop")).unwrap();

        let output = destination.path().join("folder.zip");
        zip_folder(source.path(), &output).unwrap();
        let mut archive = ZipArchive::new(File::open(output).unwrap()).unwrap();

        assert_eq!(archive.len(), 1);
        assert!(archive.by_name("outside/secret.txt").is_err());
    }
}
