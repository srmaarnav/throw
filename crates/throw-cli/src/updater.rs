use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

struct TemporaryFile(PathBuf);

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

pub async fn run(check_only: bool, yes: bool) -> Result<(), Box<dyn std::error::Error>> {
    let repository = std::env::var("THROW_REPOSITORY")
        .ok()
        .or_else(|| option_env!("THROW_REPOSITORY").map(str::to_owned))
        .ok_or_else(|| {
            std::io::Error::other(
                "this build has no release repository configured; set THROW_REPOSITORY=OWNER/REPO",
            )
        })?;
    let client = reqwest::Client::builder()
        .user_agent(format!("throw/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let release: Release = client
        .get(format!(
            "https://api.github.com/repos/{repository}/releases/latest"
        ))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let latest = release.tag_name.trim_start_matches('v');
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    let latest_version = semver::Version::parse(latest)?;
    if latest_version <= current {
        println!("You're on the latest version v{}", current);
        return Ok(());
    }
    println!("A new version is available: v{} -> v{}", current, latest);
    println!("{}", release.html_url);
    if check_only {
        return Ok(());
    }
    if !yes {
        print!("Update now? [Y/n] ");
        use std::io::Write;
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "" | "y" | "yes"
        ) {
            println!("Update cancelled.");
            return Ok(());
        }
    }
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "darwin",
        "linux" => "linux",
        other => {
            return Err(std::io::Error::other(format!(
                "automatic updates are not available for {other}"
            ))
            .into());
        }
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => {
            return Err(std::io::Error::other(format!(
                "automatic updates are not available for {other}"
            ))
            .into());
        }
    };
    let ext = if os == "windows" { ".exe" } else { "" };
    let asset_name = format!("throw-{os}-{arch}{ext}");
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| std::io::Error::other(format!("release has no {asset_name} asset")))?;
    let checksums = release
        .assets
        .iter()
        .find(|asset| asset.name == "checksums.txt")
        .ok_or_else(|| std::io::Error::other("release has no checksums.txt asset"))?;
    let checksum_text = client
        .get(&checksums.browser_download_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let expected = checksum_for(&checksum_text, &asset_name)
        .ok_or_else(|| std::io::Error::other(format!("checksum missing for {asset_name}")))?;
    let exe = std::env::current_exe()?;
    let temp_name = if os == "windows" {
        format!(".throw-update-{}.exe", std::process::id())
    } else {
        format!(".throw-update-{}", std::process::id())
    };
    let temp = exe.with_file_name(temp_name);
    let _temp_file = TemporaryFile(temp.clone());
    let response = client
        .get(&asset.browser_download_url)
        .send()
        .await?
        .error_for_status()?;
    let mut response = response;
    let mut file = tokio::fs::File::create(&temp).await?;
    let mut hasher = Sha256::new();
    use tokio::io::AsyncWriteExt;
    while let Some(chunk) = response.chunk().await? {
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected {
        return Err(std::io::Error::other("download checksum did not match checksums.txt").into());
    }
    #[cfg(unix)]
    std::fs::set_permissions(&temp, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let output = std::process::Command::new(&temp)
        .arg("--version")
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("downloaded executable failed validation").into());
    }
    #[cfg(windows)]
    {
        let backup = exe.with_extension("old");
        if backup.exists() {
            std::fs::remove_file(&backup)?;
        }
        std::fs::rename(&exe, &backup)?;
        if let Err(error) = std::fs::rename(&temp, &exe) {
            std::fs::rename(&backup, &exe)?;
            return Err(error.into());
        }
    }
    #[cfg(not(windows))]
    std::fs::rename(temp, exe)?;
    println!("Updated throw to v{}", latest);
    Ok(())
}

fn checksum_for(checksums: &str, asset_name: &str) -> Option<String> {
    checksums.lines().find_map(|line| {
        let (checksum, name) = line.split_once(char::is_whitespace)?;
        let name = name.trim().trim_start_matches('*');
        (name == asset_name).then(|| checksum.to_ascii_lowercase())
    })
}

#[cfg(test)]
mod tests {
    use super::checksum_for;

    #[test]
    fn reads_sha256sum_manifest_entries() {
        assert_eq!(
            checksum_for("abc123  throw-linux-amd64\n", "throw-linux-amd64"),
            Some("abc123".into())
        );
        assert_eq!(
            checksum_for(
                "abc123 *throw-windows-amd64.exe\n",
                "throw-windows-amd64.exe"
            ),
            Some("abc123".into())
        );
    }
}
