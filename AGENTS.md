# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/bitefoundry-tui-preview`.

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo check --locked --no-default-features --all-targets
cargo clippy --all-targets -- -D warnings
cargo clippy --no-default-features --all-targets -- -D warnings
cargo nextest run --all-targets
cargo test --doc
cargo machete --with-metadata
```

## Repo hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml`. Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`.
- **Safety**: `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` are enforced crate-wide.
- **Zero `tokio`**: this crate is a strict zero-`tokio` thin UI bridge (`bitefoundry-html` MUST keep `default-features = false` so `serve`/`tokio`/`axum` are never pulled in).
- **File size**: keep every source file `<= 600` lines.
- **Dependencies**: keep `Cargo.toml` lean and pin BiteFoundry git dependencies to exact 40-character commits; unused crates fail `cargo machete`, and advisories/licenses are checked by `cargo deny` (`deny.toml`).
- **Workflows**: pin all GitHub Actions to full 40-character commit SHAs with version comments and minimal `permissions`. Verified by `.github/workflows/workflow-security.yml`.
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`) so `git-cliff` generates accurate changelogs.
- **Scope**: keep changes focused; avoid bundling unrelated refactors with bug fixes.
