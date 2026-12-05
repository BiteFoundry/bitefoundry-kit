# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/bitefoundry-serve`.

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo check --locked --no-default-features --all-targets
cargo check --locked --features mcp --all-targets
cargo clippy --all-targets -- -D warnings
cargo clippy --no-default-features --all-targets -- -D warnings
cargo clippy --features mcp --all-targets -- -D warnings
cargo nextest run --all-targets
cargo nextest run --features mcp --all-targets
cargo test --doc
```

## Repo hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml`. Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`.
- **Safety**: `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` are enforced crate-wide.
- **Dependencies**: zero `bitefoundry-*` dependencies in the default build (opt-in `mcp` feature depends on `bitefoundry-mcp`); keep `Cargo.toml` lean; unused crates fail `cargo machete`, and advisories/licenses are checked by `cargo deny` (`deny.toml`).
- **Workflows**: pin all GitHub Actions to full 40-character commit SHAs with version comments and minimal `permissions`. Verified by `.github/workflows/workflow-security.yml`.
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`) so `git-cliff` (`cliff.toml`) generates accurate changelogs.
- **Scope**: keep changes focused; avoid bundling unrelated refactors with bug fixes.
