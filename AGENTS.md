# Agent & Contributor Guidelines

Guidelines for humans and coding agents working in `BiteFoundry/bitefoundry-kit`.

## Before writing new code

- Check [`CATALOG.md`](CATALOG.md) before writing any shared helper or adding a new crate — `updater`, `confirm`, `toast`, `theme::picker`, `bitefoundry-serve` security guards, and `bitefoundry-mcp` safety gates already exist.
- Check [`examples/skeleton`](examples/skeleton) as the reference 4-in-1 app entry point (CLI, HTTP, MCP, TUI) before scaffolding a new BiteFoundry app or integration pattern.

## Local verification (run before committing)

```sh
cargo fmt --all -- --check
cargo check --workspace --locked --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace --all-targets -j 2
cargo test --workspace --doc
cargo check --workspace --locked --all-features --all-targets
cargo clippy --workspace --all-features --all-targets -- -D warnings
cargo nextest run --workspace --all-features --all-targets -j 2
cargo test --workspace --all-features --doc
node scripts/sync-catalog.mjs --check
cargo deny check
```

## Repo hygiene rules

- **Toolchain**: pinned via `rust-toolchain.toml`. Do not bypass `cargo fmt` or add crate-wide `#![allow(...)]`.
- **Catalog sync**: whenever you change a crate's `description`, `[features]`, or top-level `pub mod` items, run `node scripts/sync-catalog.mjs` and commit the updated `CATALOG.md` (pure LF).
- **Dependencies**: keep workspace dependencies lean; advisories and licenses are checked by `cargo deny check` (`deny.toml`).
- **Workflows**: pin all GitHub Actions to full 40-character commit SHAs with version comments and minimal `permissions`.
- **Commits**: use Conventional Commits (`feat:`, `fix:`, `perf:`, `refactor:`, `docs:`, `ci:`, `chore:`).
- **Scope**: keep changes focused; avoid bundling unrelated refactors with bug fixes.
