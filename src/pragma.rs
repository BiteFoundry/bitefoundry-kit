//! SQLite PRAGMA configuration, schema introspection, and transactional `user_version` migrations.

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::pool::SqlitePoolConfig;

/// Signature of a single versioned schema migration step executed inside an immediate transaction.
pub type MigrationFn = fn(&Transaction<'_>) -> Result<()>;

/// Configures standard WAL writer PRAGMAs and prepared-statement cache capacity on `conn`.
///
/// Applies:
/// - `PRAGMA journal_mode = WAL`
/// - `PRAGMA journal_size_limit`
/// - `PRAGMA synchronous = NORMAL`
/// - `PRAGMA foreign_keys = ON`
/// - `PRAGMA busy_timeout`
/// - `PRAGMA temp_store = MEMORY`
/// - `PRAGMA cache_size`
/// - `PRAGMA mmap_size`
/// - `set_prepared_statement_cache_capacity`
pub fn apply_writer_pragmas(conn: &Connection, cfg: &SqlitePoolConfig) -> rusqlite::Result<()> {
    conn.set_prepared_statement_cache_capacity(cfg.stmt_cache_capacity);
    let busy_timeout = i64::try_from(cfg.busy_timeout_ms).unwrap_or(i64::MAX);
    let journal_limit = i64::try_from(cfg.journal_size_limit_bytes).unwrap_or(i64::MAX);
    let mmap_size = i64::try_from(cfg.mmap_size_bytes).unwrap_or(i64::MAX);
    let cache_size = cfg.cache_size_kib;

    conn.execute_batch(&format!(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA journal_size_limit = {journal_limit};
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;
        PRAGMA busy_timeout = {busy_timeout};
        PRAGMA temp_store = MEMORY;
        PRAGMA cache_size = {cache_size};
        PRAGMA mmap_size = {mmap_size};
        "
    ))
}

/// Configures read-only WAL reader PRAGMAs and prepared-statement cache capacity on `conn`.
///
/// Applies:
/// - `PRAGMA query_only = ON`
/// - `PRAGMA busy_timeout`
/// - `PRAGMA temp_store = MEMORY`
/// - `PRAGMA cache_size`
/// - `PRAGMA mmap_size`
/// - `set_prepared_statement_cache_capacity`
pub fn apply_reader_pragmas(conn: &Connection, cfg: &SqlitePoolConfig) -> rusqlite::Result<()> {
    conn.set_prepared_statement_cache_capacity(cfg.stmt_cache_capacity);
    let busy_timeout = i64::try_from(cfg.busy_timeout_ms).unwrap_or(i64::MAX);
    let mmap_size = i64::try_from(cfg.mmap_size_bytes).unwrap_or(i64::MAX);
    let cache_size = cfg.cache_size_kib;

    conn.execute_batch(&format!(
        "
        PRAGMA query_only = ON;
        PRAGMA busy_timeout = {busy_timeout};
        PRAGMA temp_store = MEMORY;
        PRAGMA cache_size = {cache_size};
        PRAGMA mmap_size = {mmap_size};
        "
    ))
}

/// Reads `PRAGMA user_version` from `conn`.
pub fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version;", [], |row| row.get(0))
}

/// Updates `PRAGMA user_version` on `conn`.
pub fn set_user_version(conn: &Connection, version: i64) -> rusqlite::Result<()> {
    conn.pragma_update(None, "user_version", version)
}

/// Returns `true` if a table or virtual table named `table` exists in `sqlite_master`.
pub fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )
}

/// Returns `true` if `table` contains a column named `col`.
///
/// Uses SQLite's parameter-bound `pragma_table_info(?1)` table-valued function so `table`
/// is never string-interpolated into SQL.
pub fn column_exists(conn: &Connection, table: &str, col: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
        [table, col],
        |row| row.get(0),
    )
}

/// Runs versioned schema migrations atomically and idempotently using `PRAGMA user_version`.
///
/// Migrations are ordered by ascending version number (duplicates or non-positive versions
/// return an error). Each pending migration (`version > current_user_version`) executes inside
/// its own `BEGIN IMMEDIATE` transaction that re-checks `user_version` to stay safe under
/// concurrent multi-process startup, applies the step, stamps `PRAGMA user_version = version`,
/// and commits. Returns the resulting `user_version`.
pub fn run_migrations(conn: &mut Connection, migrations: &[(i64, MigrationFn)]) -> Result<i64> {
    let mut ordered: Vec<(i64, MigrationFn)> = migrations.to_vec();
    ordered.sort_by_key(|(v, _)| *v);
    for pair in ordered.windows(2) {
        if pair[0].0 == pair[1].0 {
            bail!("Duplicate SQLite migration version: {}", pair[0].0);
        }
    }
    if let Some((first_ver, _)) = ordered.first() {
        if *first_ver <= 0 {
            bail!("SQLite migration version must be positive, got {first_ver}");
        }
    }

    let mut current = user_version(conn).context("Failed to read SQLite user_version")?;
    for (version, step) in ordered {
        if version <= current {
            continue;
        }
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .with_context(|| format!("Failed to begin migration transaction v{version}"))?;
        let tx_ver = user_version(&tx)
            .with_context(|| format!("Failed to check user_version in migration v{version}"))?;
        if tx_ver >= version {
            current = tx_ver;
            continue;
        }
        step(&tx).with_context(|| format!("SQLite migration v{version} failed"))?;
        set_user_version(&tx, version)
            .with_context(|| format!("Failed to stamp PRAGMA user_version = {version}"))?;
        tx.commit()
            .with_context(|| format!("Failed to commit SQLite migration v{version}"))?;
        current = version;
    }

    Ok(current)
}
