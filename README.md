# Throw

[![CI](https://github.com/srmaarnav/throw/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/srmaarnav/throw/actions/workflows/ci.yml)

Throw is a standalone Rust command-line app for transferring files directly
between devices on a local network. The sender serves a file over HTTP; the
receiver downloads it with Throw, `curl`, or a web browser. There is no account,
cloud storage, or central transfer service.

> **Network security:** transfers use plain HTTP and the share server listens
> on all network interfaces. There is no authentication or encryption. Share
> only on a trusted network, send links only to intended recipients, and do not
> expose the listening port to the public internet.

## Contents

- [Quick start](#quick-start)
- [Install](#install)
- [Commands](#commands)
- [How transfers work](#how-transfers-work)
- [Network security](#network-security)
- [Troubleshooting](#troubleshooting)
- [Limitations](#limitations)
- [Build from source](#build-from-source)
- [Releases](#releases)
- [Development and tests](#development-and-tests)
- [License](#license)

## Quick start

Install the latest release:

```sh
curl -fsSL https://raw.githubusercontent.com/srmaarnav/throw/main/install.sh \
  | THROW_REPOSITORY=srmaarnav/throw sh
```

Share a file:

```sh
throw ./report.pdf
```

Throw prints a link for devices that can reach the sender on the same local
network. On the receiving device, download it with:

```sh
throw pull 'http://SENDER_IP:8080/DEVICE/download/report.pdf'
```

You can also open the link in a browser or use `curl`:

```sh
curl -C - -o report.pdf 'http://SENDER_IP:8080/DEVICE/download/report.pdf'
```

Replace the example link with the exact URL printed by Throw.

## Install

### Linux and macOS

The installer detects the operating system and CPU architecture, downloads the
matching release asset, verifies its SHA-256 checksum, and installs `throw`:

```sh
curl -fsSL https://raw.githubusercontent.com/srmaarnav/throw/main/install.sh \
  | THROW_REPOSITORY=srmaarnav/throw sh
```

### Windows PowerShell

```powershell
$installer = Join-Path $env:TEMP "throw-install.ps1"
Invoke-WebRequest https://raw.githubusercontent.com/srmaarnav/throw/main/install.ps1 -OutFile $installer
& $installer -Repository srmaarnav/throw
Remove-Item $installer
```

Installers are provided for Linux, macOS, and Windows on amd64 and arm64.
Linux release binaries are built on Ubuntu 22.04 and require glibc 2.35 or
newer.
You can also download a binary and `checksums.txt` from
[GitHub Releases](https://github.com/srmaarnav/throw/releases).

## Commands

```text
throw [-t seconds] [-p port] [-q] [-y] <file-or-folder>
throw pull [-c 1-16] <link>
throw stream [-c 1-16] <link>
throw logs [-n count] [--path] [--clear]
throw update [--check] [-y]
throw --version
```

| Command | Description |
| --- | --- |
| `throw <file>` | Share a file. The link expires after 300 seconds by default. |
| `throw -t 600 -p 9000 <file>` | Share for 600 seconds, preferring port 9000. The default port is 8080; if the selected port is busy, Throw picks a free one. |
| `throw -y <folder>` | Zip a folder and share the archive without an interactive confirmation. |
| `throw pull <link>` | Download a link to Throw's downloads directory. |
| `throw stream <link>` | Compatibility alias for `pull`. |
| `throw pull -c 8 <link>` | Request up to eight connections for a sufficiently large, Range-capable file. |
| `throw logs -n 50` | Show the most recent 50 local activity records. |
| `throw logs --path` | Print the activity log path. |
| `throw logs --clear` | Clear the activity log. |
| `throw update --check` | Check whether a newer GitHub release is available without installing it. |

In an interactive terminal, sharing and downloading show a live full-screen
progress view. On the sender, it displays the share link, expiry countdown,
active connections, and aggregate bytes sent. On the receiver, it displays
completed file bytes separately from network bytes received, plus speed and
ETA; this keeps the progress bar accurate when a range is retried. Press
`Ctrl+C` to stop the operation.

Use `-q` when sharing to disable the full-screen view and keep plain terminal
output. Non-interactive output is plain text automatically. Folder sharing
creates a temporary ZIP archive before serving it; symbolic links inside the
folder are skipped rather than followed.

Downloads, logs, and temporary files are stored next to the executable when
that location is writable; otherwise Throw uses the platform's user data
directory.

## How transfers work

1. The sender starts a temporary HTTP server and prints a device-accessible
   link. The server stops when its expiry time is reached or the process exits.
2. The receiver requests the file directly from the sender. No file is uploaded
   to an intermediary.
3. Throw streams data to disk. Single-connection downloads can resume from
   saved partial data when the sender provides a stable ETag or Last-Modified
   validator; Throw uses `If-Range` to avoid joining bytes from different file
   versions.
4. For files larger than 8 MiB, Throw can request multiple HTTP byte ranges
   (`-c` controls the requested connection count, from 1 to 16; the default is
   4). It saves completed 8 MiB ranges and retries transient range failures up
   to three attempts. Completed ranges can be reused after interruption when
   the sender provides a stable validator.

Throw works independently of the original Go Toss application. Both programs
can also interoperate using their shared HTTP file protocol. The Toss reference
code is kept locally in `toss/` and excluded from this repository's Git
history.

## Network security

The share server binds to all network interfaces. Transfers use plain HTTP:
there is no encryption, account, or authentication. Anyone who can reach the
server and obtains the link can access the shared file until the share expires
or the sender exits Throw.

Use Throw only on a trusted network, share links with intended recipients, and
avoid sharing sensitive files over networks you do not control. Do not forward
the listening port from a router or expose it directly to the public internet.
If a receiver cannot connect, check that both devices are on a network that
allows device-to-device traffic and that the sender's firewall permits the
printed port.

## Troubleshooting

- **The link does not open:** use the exact URL Throw printed, not `localhost`
  or `127.0.0.1` on the receiving device. Confirm both devices can communicate
  on the local network and check the sender's firewall.
- **The port differs from the requested port:** it was already in use; Throw
  selected a free port and printed the link with that port.
- **The link stopped working:** the share expired after its configured
  duration, or the sender process exited. Start a new share and send its new
  link.
- **`throw update` cannot find a repository:** set
  `THROW_REPOSITORY=srmaarnav/throw` for local builds.

## Limitations

- If a sender does not provide a stable ETag or Last-Modified validator,
  Throw safely restarts an interrupted download instead of reusing unverified
  partial data.
- Only one active download of a given URL is allowed per Throw installation so
  concurrent pulls cannot modify the same partial file.
- The sender TUI reports aggregate activity rather than per-recipient progress.
- `throw update` requires a release repository. Official release builds are
  configured for `srmaarnav/throw`; for a local build, set
  `THROW_REPOSITORY=srmaarnav/throw`.
- Transfers are unauthenticated and unencrypted HTTP. See
  [Network security](#network-security) before sharing.

## Build from source

Requirements: Git, the stable Rust toolchain, and Cargo.

```sh
git clone https://github.com/srmaarnav/throw.git
cd throw
cargo build --release -p throw-cli
./target/release/throw --help
```

The binary is written to `target/release/throw` (or `throw.exe` on Windows).
Sharing and downloading work without a GitHub account or published release.
Only automatic updates require a configured release repository:

```sh
THROW_REPOSITORY=srmaarnav/throw cargo run --release -p throw-cli -- update --check
```

## Releases

The [Release workflow](.github/workflows/release.yml) runs on pushes to `main`
and can also be started manually from the GitHub Actions tab. It:

1. Checks formatting and runs the workspace tests.
2. Reads the `throw-cli` version from `crates/throw-cli/Cargo.toml`.
3. Builds Linux, macOS, and Windows binaries for amd64 and arm64 when there is
   no existing `vX.Y.Z` release.
4. Publishes platform-specific releases (`linux-X.Y.Z`, `darwin-X.Y.Z`, and
   `win-X.Y.Z`) and a combined `vX.Y.Z` release marked latest.
5. Attaches SHA-256 checksums used by the installers and `throw update`.

To publish a new release, set a new stable `X.Y.Z` version in
`crates/throw-cli/Cargo.toml`, run the development checks, then commit and push
the change to `main`. A push without a version bump still runs checks but does
not create another release when the matching `vX.Y.Z` release already exists.

## Development and tests

```sh
cargo fmt --all -- --check
cargo test --workspace
cargo build --release --workspace
tests/e2e.sh
```

GitHub Actions also builds release binaries for all six supported
OS/architecture combinations on pushes and pull requests.

## License

Throw is distributed under the MIT License. See [LICENSE](LICENSE), which
retains the original Toss copyright notice.
