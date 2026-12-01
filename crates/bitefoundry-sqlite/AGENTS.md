# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/bitefoundry-sqlite`.

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo check --locked --all-features --all-targets
cargo clippy --all-targets -- -D warnings
cargo clippy --all-features --all-targets -- -D warnings
cargo nextest run --all-features --all-targets
cargo test --all-features --doc
```

## Repo hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml`. Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`.
- **Safety**: `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` are enforced crate-wide.
- **Dependencies**: keep `Cargo.toml` lean (zero `tokio` and zero `bitefoundry-*` dependencies — only `rusqlite` and `anyhow`); do not enable `rusqlite/bundled` in default features (expose opt-in `bundled` feature and enable it in `[dev-dependencies]`). Unused crates fail `cargo machete`, and advisories/licenses are checked by `cargo deny` (`deny.toml`).
- **Workflows**: pin all GitHub Actions to full 40-character commit SHAs with version comments and minimal `permissions`. Verified by `.github/workflows/workflow-security.yml`.
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`) so `git-cliff` (`cliff.toml`) generates accurate changelogs.
- **Scope**: keep changes focused; avoid bundling unrelated refactors with bug fixes.
