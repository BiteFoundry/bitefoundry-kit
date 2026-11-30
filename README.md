# bitefoundry-sqlite

Shared thin, non-ORM SQLite helper for BiteFoundry applications — WAL configuration, bounded concurrent reader pool with RAII guards, transactional `user_version` migrations, and FTS5 (`trigram` / `unicode61`) + CJK/short-query `LIKE` fallback utilities.

Designed to stay ultra-lean (zero `tokio` and zero `bitefoundry-*` dependencies — only `rusqlite` and `anyhow`), with `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` enforced crate-wide.

## Feature Flags

- `default = []` — does not force `rusqlite/bundled`, letting downstream apps control SQLite linkage.
- `bundled` — enables `rusqlite/bundled` (also enabled in `[dev-dependencies]` for self-contained tests).

## Modules

| Module | Key Types & Functions | Purpose |
| --- | --- | --- |
| [`pool`](src/pool.rs) | `DEFAULT_READER_POOL_SIZE`, `SqlitePoolConfig`, `SqlitePool`, `ReadConnGuard` | Writer mutex + bounded read-only WAL reader pool with RAII connection return, `:memory:` writer fallback, read-only open, and `shrink_memory` |
| [`pragma`](src/pragma.rs) | `apply_writer_pragmas`, `apply_reader_pragmas`, `user_version`, `set_user_version`, `table_exists`, `column_exists`, `run_migrations`, `MigrationFn` | Consistent WAL/mmap/cache/busy_timeout PRAGMAs, schema introspection, and atomic idempotent `user_version` migrations |
| [`fts`](src/fts.rs) | `FtsTokenizer`, `ensure_fts5_table`, `escape_like`, `contains_cjk`, `build_fts5_query`, `should_use_like_fallback`, `build_contextual_snippet` | Trigram-with-`unicode61` fallback FTS5 setup, injection/syntax-safe `MATCH` quoting, CJK/short-query `LIKE` heuristics, and UTF-8 safe contextual excerpts |

## License

MIT — see [LICENSE](LICENSE).
