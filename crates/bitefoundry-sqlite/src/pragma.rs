//! SQLite PRAGMA configuration, schema introspection, and transactional `user_version` migrations.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, Error, ErrorCode, Transaction, TransactionBehavior};

use crate::pool::SqlitePoolConfig;

/// Process-wide SQLite soft heap limit (32 MiB): page caches and `temp_store = MEMORY`
/// sorts shrink back toward it instead of growing without bound.
const SOFT_HEAP_LIMIT_BYTES: i64 = 32 * 1024 * 1024;

/// Signature of a single versioned schema migration step executed inside an immediate transaction.
pub type MigrationFn = fn(&Transaction<'_>) -> Result<()>;

/// Configures standard WAL writer PRAGMAs and prepared-statement cache capacity on `conn`.
///
/// Applies:
/// - `PRAGMA busy_timeout` (first, so later locking PRAGMAs wait on concurrent openers)
/// - `PRAGMA journal_mode = WAL` (only when the database is not already in WAL mode)
/// - `PRAGMA journal_size_limit`
/// - `PRAGMA synchronous = NORMAL`
/// - `PRAGMA foreign_keys = ON`
/// - `PRAGMA temp_store = MEMORY`
/// - `PRAGMA cache_size`
/// - `PRAGMA mmap_size`
/// - `PRAGMA soft_heap_limit` (32 MiB, process-wide)
/// - `set_prepared_statement_cache_capacity`
pub fn apply_writer_pragmas(conn: &Connection, cfg: &SqlitePoolConfig) -> rusqlite::Result<()> {
    apply_writer_pragmas_with_journal(conn, cfg, false)
}

pub(crate) fn apply_writer_pragmas_with_journal(
    conn: &Connection,
    cfg: &SqlitePoolConfig,
    delete_journal: bool,
) -> rusqlite::Result<()> {
    conn.set_prepared_statement_cache_capacity(cfg.stmt_cache_capacity);
    let busy_timeout = i64::try_from(cfg.busy_timeout_ms).unwrap_or(i64::MAX);
    let journal_limit = i64::try_from(cfg.journal_size_limit_bytes).unwrap_or(i64::MAX);
    let mmap_size = i64::try_from(cfg.mmap_size_bytes).unwrap_or(i64::MAX);
    let cache_size = cfg.cache_size_kib;
    let (journal_mode, synchronous) = if delete_journal {
        ("DELETE", "FULL")
    } else {
        ("WAL", "NORMAL")
    };

    conn.execute_batch(&format!("PRAGMA busy_timeout = {busy_timeout};"))?;
    let in_target_mode = || {
        conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
            .map(|mode| mode.eq_ignore_ascii_case(journal_mode))
    };
    // Switching journal_mode needs a write lock SQLite does not busy-wait for, so skip it when
    // already set. A concurrent opener mid-switch makes it fail fast with SQLITE_BUSY: wait for
    // that opener's write lock (BEGIN IMMEDIATE honours busy_timeout), then accept its switch.
    if !in_target_mode()? {
        match conn.execute_batch(&format!("PRAGMA journal_mode = {journal_mode};")) {
            Err(err) if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => {
                conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;")?;
                if !in_target_mode()? {
                    return Err(err);
                }
            }
            other => other?,
        }
    }
    conn.execute_batch(&format!(
        "
        PRAGMA journal_size_limit = {journal_limit};
        PRAGMA synchronous = {synchronous};
        PRAGMA foreign_keys = ON;
        PRAGMA temp_store = MEMORY;
        PRAGMA cache_size = {cache_size};
        PRAGMA mmap_size = {mmap_size};
        PRAGMA soft_heap_limit = {SOFT_HEAP_LIMIT_BYTES};
        "
    ))
}

/// Returns whether the error chain reports SQLite corruption or an invalid database file.
pub fn is_corruption_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        matches!(cause.downcast_ref::<Error>(), Some(Error::SqliteFailure(ffi, _))
            if matches!(ffi.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
    })
}

/// Moves a corrupt database to `<path>.corrupt-<unix_ms>` after its connections are closed.
/// Attempts to move the WAL, shared-memory, and rollback journal sidecars alongside it.
pub fn quarantine_corrupt_db(path: &Path) -> std::io::Result<PathBuf> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let with_suffix = |path: &Path, suffix: &str| {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        PathBuf::from(name)
    };
    let backup = with_suffix(path, &format!(".corrupt-{timestamp}"));
    std::fs::rename(path, &backup)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::rename(with_suffix(path, suffix), with_suffix(&backup, suffix));
    }
    Ok(backup)
}

/// Configures read-only WAL reader PRAGMAs and prepared-statement cache capacity on `conn`.
///
/// Applies:
/// - `PRAGMA query_only = ON`
/// - `PRAGMA busy_timeout`
/// - `PRAGMA temp_store = MEMORY`
/// - `PRAGMA cache_size`
/// - `PRAGMA mmap_size`
/// - `PRAGMA soft_heap_limit` (32 MiB, process-wide)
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
        PRAGMA soft_heap_limit = {SOFT_HEAP_LIMIT_BYTES};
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

#[cfg(test)]
mod tests {
    use std::{fs::OpenOptions, io::Write};

    use tempfile::tempdir;

    use super::*;
    use crate::SqlitePool;

    #[test]
    fn quarantine_moves_database_and_sidecars() -> std::io::Result<()> {
        let dir = tempdir()?;
        let path = dir.path().join("index.db");
        let files = [
            ("", b"database".as_slice()),
            ("-wal", b"wal"),
            ("-shm", b"shm"),
            ("-journal", b"journal"),
        ];
        for (suffix, contents) in files {
            std::fs::write(dir.path().join(format!("index.db{suffix}")), contents)?;
        }

        let backup = quarantine_corrupt_db(&path)?;
        assert_eq!(backup.parent(), Some(dir.path()));
        let name = backup.file_name().unwrap().to_str().unwrap();
        let timestamp = name.strip_prefix("index.db.corrupt-").unwrap();
        assert!(timestamp.parse::<u128>().is_ok());
        for (suffix, contents) in files {
            assert!(!dir.path().join(format!("index.db{suffix}")).exists());
            assert_eq!(
                std::fs::read(dir.path().join(format!("{name}{suffix}")))?,
                contents
            );
        }
        Ok(())
    }

    #[test]
    fn network_writer_pragmas_use_delete_journal_full_sync_and_no_mmap() {
        let dir = tempdir().unwrap();
        let conn = Connection::open(dir.path().join("network.db")).unwrap();
        apply_writer_pragmas(&conn, &SqlitePoolConfig::default()).unwrap();
        let cfg = SqlitePoolConfig {
            mmap_size_bytes: 0,
            ..SqlitePoolConfig::default()
        };
        apply_writer_pragmas_with_journal(&conn, &cfg, true).unwrap();

        let journal: String = conn
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        let synchronous: i64 = conn
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .unwrap();
        let mmap_size: i64 = conn
            .pragma_query_value(None, "mmap_size", |row| row.get(0))
            .unwrap();
        assert_eq!((journal.as_str(), synchronous, mmap_size), ("delete", 2, 0));

        conn.execute_batch("CREATE TABLE entries (id INTEGER); INSERT INTO entries VALUES (42);")
            .unwrap();
        let id: i64 = conn
            .query_row("SELECT id FROM entries", [], |row| row.get(0))
            .unwrap();
        assert_eq!(id, 42);
    }

    #[test]
    fn corrupted_database_open_error_is_detected() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("corrupted.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE entries (id INTEGER);")
            .unwrap();
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .write_all(&[0; 4096])
            .unwrap();

        let err = SqlitePool::open(&path).unwrap_err();
        assert!(is_corruption_error(&err), "{err:#}");
    }
}
