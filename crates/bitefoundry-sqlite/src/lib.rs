//! Thin, non-ORM SQLite WAL, reader-pool, migration, and FTS5 helper for BiteFoundry apps.
//!
//! Provides:
//! - [`SqlitePool`] with a serialized writer connection, bounded read-only WAL reader pool,
//!   RAII [`ReadConnGuard`], seamless `:memory:` fallback, and `PRAGMA optimize`/`shrink_memory`.
//! - [`pragma`] helpers for WAL/mmap/cache/busy-timeout setup, schema introspection, and
//!   transactional idempotent `PRAGMA user_version` migrations.
//! - [`fts`] helpers for `trigram` (with `unicode61` fallback) FTS5 virtual tables, safe FTS5
//!   `MATCH` quoting, CJK / short-query `LIKE` fallback detection, and UTF-8 safe contextual
//!   snippets.
//!
//! # Example
//!
//! ```rust
//! use bitefoundry_sqlite::{
//!     build_contextual_snippet, build_fts5_query, ensure_fts5_table, run_migrations,
//!     should_use_like_fallback, FtsTokenizer, SqlitePool,
//! };
//!
//! let pool = SqlitePool::open_in_memory().expect("open in-memory pool");
//! {
//!     let mut conn = pool.write_conn();
//!     let ver = run_migrations(
//!         &mut conn,
//!         &[(1, |tx| {
//!             tx.execute_batch("CREATE TABLE docs (id INTEGER PRIMARY KEY, body TEXT NOT NULL);")?;
//!             Ok(())
//!         })],
//!     )
//!     .expect("run migrations");
//!     assert_eq!(ver, 1);
//!
//!     let tok = ensure_fts5_table(&conn, "docs_fts", &["body"], None, None).expect("fts5");
//!     assert!(matches!(tok, FtsTokenizer::Trigram | FtsTokenizer::Unicode61));
//! }
//!
//! assert_eq!(build_fts5_query("hello \"world\"").as_deref(), Some("\"hello\" \"\"\"world\"\"\""));
//! assert!(should_use_like_fallback("회의", FtsTokenizer::Trigram));
//! assert!(build_contextual_snippet("앞쪽 내용 회의록 정리 완료", "회의록", 12).contains("회의록"));
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod fs_probe;
pub mod fts;
pub mod pool;
pub mod pragma;

pub use fs_probe::is_network_filesystem;
pub use fts::{
    build_contextual_snippet, build_fts5_query, contains_cjk, ensure_fts5_table, escape_like,
    should_use_like_fallback, FtsTokenizer,
};
pub use pool::{ReadConnGuard, SqlitePool, SqlitePoolConfig, DEFAULT_READER_POOL_SIZE};
pub use pragma::{
    apply_reader_pragmas, apply_writer_pragmas, column_exists, is_corruption_error,
    quarantine_corrupt_db, run_migrations, set_user_version, table_exists, user_version,
    MigrationFn,
};
