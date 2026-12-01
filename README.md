# bitefoundry-kit

Unified Cargo workspace housing the 11 shared Rust crates used across BiteFoundry CLI, HTTP, MCP, and TUI applications.

- **Crate catalog & module index**: [`CATALOG.md`](CATALOG.md)
- **Reference 4-in-1 app skeleton**: [`examples/skeleton`](examples/skeleton)
- **Contributor & agent guidelines**: [`AGENTS.md`](AGENTS.md)

## Quick checks

```sh
cargo check --workspace --locked --all-targets
cargo test --workspace --doc
node scripts/sync-catalog.mjs --check
```

## License

[MIT](LICENSE)
