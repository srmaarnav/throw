use std::path::PathBuf;

pub fn app_dir(sub: &str) -> std::io::Result<PathBuf> {
    let candidate = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|base| base.join(sub)));
    if let Some(candidate) = candidate.filter(|candidate| {
        std::fs::create_dir_all(candidate).is_ok()
            && std::fs::File::create(candidate.join(".write-test")).is_ok()
    }) {
        let _ = std::fs::remove_file(candidate.join(".write-test"));
        return Ok(candidate);
    }
    let base = dirs::data_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("throw")
        .join(sub);
    std::fs::create_dir_all(&base)?;
    Ok(base)
}
