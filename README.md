# Throw

Throw is a Rust-native, local peer-to-peer file sharing CLI. It is being built
as a compatible rewrite of the MIT-licensed Toss application found in `toss/`.

The original Toss repository is preserved as an untouched reference and is
excluded from the root Git repository.

## Status

This repository is in active development. The compatibility baseline and Rust
workspace have been established; HTTP sharing and pull behavior are under implementation.

## Workspace

- `crates/throw-core`: protocol, naming, state, and platform-independent logic
- `crates/throw-cli`: command-line executable and terminal behavior
