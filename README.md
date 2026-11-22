# Throw

Throw is a Rust-native, local peer-to-peer file sharing CLI. It is being built
as a compatible rewrite of the MIT-licensed Toss application found in `toss/`.

The original Toss repository is preserved as an untouched reference and is
excluded from the root Git repository.

## Status

Throw implements compatible file and folder sharing, resumable single-stream pulls,
parallel Range pulls, JSON activity logs, and release updates. Go Toss and Throw
binary interoperability is supported.

## Workspace

- `crates/throw-core`: protocol, naming, state, and platform-independent logic
- `crates/throw-cli`: command-line executable and terminal behavior

## Commands

```text
throw [-t seconds] [-p port] [-q] [-y] <file|folder>
throw pull [-c 1-16] <link>
throw stream [-c 1-16] <link>
throw logs [-n count] [--path] [--clear]
throw update [--check] [-y]
throw -v
```

## Development

```text
cargo fmt --all
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release --workspace
```
