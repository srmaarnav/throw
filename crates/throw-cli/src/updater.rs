use serde::Deserialize;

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
    let client = reqwest::Client::builder()
        .user_agent(format!("throw/{}", env!("CARGO_PKG_VERSION")))
        .build()?;
    let release: Release = client
        .get("https://api.github.com/repos/snyype/throw/releases/latest")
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
    let os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "amd64"
    } else {
        "arm64"
    };
    let ext = if cfg!(target_os = "windows") {
        ".exe"
    } else {
        ""
    };
    let asset_name = format!("throw-{os}-{arch}{ext}");
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == asset_name)
        .ok_or_else(|| std::io::Error::other(format!("release has no {asset_name} asset")))?;
    let exe = std::env::current_exe()?;
    let temp = exe.with_file_name(format!(".throw-update-{}", std::process::id()));
    let mut file = std::fs::File::create(&temp)?;
    let response = client
        .get(&asset.browser_download_url)
        .send()
        .await?
        .error_for_status()?;
    let bytes = response.bytes().await?;
    use std::io::Write;
    file.write_all(&bytes)?;
    file.flush()?;
    drop(file);
    #[cfg(unix)]
    std::fs::set_permissions(&temp, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    let output = std::process::Command::new(&temp).arg("--version").output();
    if output.is_err() || !output.unwrap().status.success() {
        std::fs::remove_file(temp).ok();
        return Err(std::io::Error::other("downloaded executable failed validation").into());
    }
    #[cfg(windows)]
    std::fs::rename(&exe, exe.with_extension("old"))?;
    std::fs::rename(temp, exe)?;
    println!("Updated throw to v{}", latest);
    Ok(())
}
