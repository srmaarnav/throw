# Throw

Throw is a standalone Rust command-line application for sharing files directly
between devices on a local network. The sender runs a temporary HTTP server;
receivers can use Throw, `curl`, or a web browser. There is no account, cloud
storage, or central transfer service.

The original MIT-licensed Toss repository is kept in `toss/` as a local,
untouched compatibility reference. It is excluded from this repository's Git
history.

## What works today

- Share one file over HTTP, streaming from disk.
- Share a folder by creating a temporary ZIP (`-y` skips confirmation).
- Choose an expiry duration and port; a busy port falls back to a free one.
- Download with `throw pull` or `throw stream`.
- Resume a single-stream download from its `.part` file when the sender supports
  HTTP Range requests.
- Use multiple HTTP Range requests for files larger than 8 MiB (`-c` sets the
  connection count, 4 by default).
- Inspect and clear local JSON-lines activity logs.
- Use the binary independently of the Go Toss application. Throw and Toss also
  interoperate over their shared HTTP file protocol.

Parallel pulls currently do not persist completed segment progress or retry
failed segments. The live transfer dashboard and richer cross-platform UX are
still being developed. `-q` is accepted for CLI compatibility but has no
dashboard to suppress yet. `throw update` is available in release builds
configured for this GitHub repository; local builds need
`THROW_REPOSITORY=OWNER/REPO`.

## Usage

```text
throw [-t seconds] [-p port] [-q] [-y] <file|folder>
throw pull [-c 1-16] <link>
throw stream [-c 1-16] <link>
throw logs [-n count] [--path] [--clear]
throw update [--check] [-y]
throw -v
```

Examples:

```sh
throw report.pdf
throw -t 600 -p 9000 report.pdf
throw -y photos
throw pull -c 8 http://192.168.1.20:8080/laptop/download/report.pdf
curl -C - -o report.pdf http://192.168.1.20:8080/laptop/download/report.pdf
throw logs -n 50
```

The downloads, logs, and temporary ZIP files are stored next to the executable
when that location is writable; otherwise Throw uses the platform's user data
directory.

## Install a release

After this repository is published, replace `OWNER/REPO` with its GitHub path.
The installer selects the OS and architecture and verifies the release
`checksums.txt` before installing.

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/OWNER/REPO/main/install.sh \
  | THROW_REPOSITORY=OWNER/REPO sh
```

Windows PowerShell:

```powershell
$installer = Join-Path $env:TEMP "throw-install.ps1"
Invoke-WebRequest https://raw.githubusercontent.com/OWNER/REPO/main/install.ps1 -OutFile $installer
& $installer -Repository OWNER/REPO
Remove-Item $installer
```

Or download the platform binary and `checksums.txt` directly from the
[GitHub Releases](https://github.com/OWNER/REPO/releases) page.

## Build from source

Requirements: Rust stable toolchain and Cargo.

```sh
cargo build --release -p throw-cli
./target/release/throw --help
```

Local file sharing and pulling work without publishing a release. Automatic
updates require the release repository to be configured:

```sh
THROW_REPOSITORY=OWNER/REPO cargo run --release -p throw-cli -- update --check
```

## Publish releases and documentation

The [Release & Pages workflow](.github/workflows/release.yml):

1. Checks formatting, Clippy, and tests.
2. Deploys the static `docs/` site to GitHub Pages on every push to `main`.
3. Builds Linux, macOS, and Windows binaries for amd64 and arm64 when the
   `throw-cli` version has no matching `vX.Y.Z` tag.
4. Publishes `linux-X.Y.Z`, `darwin-X.Y.Z`, and `win-X.Y.Z` platform releases,
   plus a combined `vX.Y.Z` release marked latest.
5. Publishes SHA-256 checksums used by both installers and `throw update`.

To publish a release:

1. Set the version in `crates/throw-cli/Cargo.toml` to a new stable
   `X.Y.Z` version.
2. Run the development checks below, commit the version bump, and push or merge
   it to `main`.
3. In repository Settings → Pages, select **GitHub Actions** as the publishing
   source once.
4. Review the Release & Pages workflow and the generated release assets.

Pushing to `main` without changing the version still validates the code and
deploys the documentation, but does not publish another release.

## Development checks

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
tests/e2e.sh
```

## License

Throw is distributed under the MIT License. See [LICENSE](LICENSE), which
retains the original Toss copyright notice. The `toss/` reference repository
itself is excluded from commits.
