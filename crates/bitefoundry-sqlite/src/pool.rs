//! Bounded WAL reader pool paired with a serialized writer connection and RAII guards.

use std::{
    fs,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

use anyhow::{anyhow, Context, Result};
use rusqlite::{Connection, OpenFlags};

use crate::is_network_filesystem;
use crate::pragma::{
    apply_reader_pragmas, apply_writer_pragmas, apply_writer_pragmas_with_journal,
};

/// Default maximum number of idle read-only WAL connections retained by [`SqlitePool`].
pub const DEFAULT_READER_POOL_SIZE: usize = 2;

const DEFAULT_BUSY_TIMEOUT_MS: u64 = 5_000;
const DEFAULT_CACHE_SIZE_KIB: i32 = -2_000;
const DEFAULT_MMAP_SIZE_BYTES: u64 = 32 * 1024 * 1024;
const DEFAULT_JOURNAL_SIZE_LIMIT_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_STMT_CACHE_CAPACITY: usize = 64;

/// Configuration knobs for [`SqlitePool`] and connection PRAGMA tuning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlitePoolConfig {
    /// Maximum number of idle read-only WAL connections retained in the reader pool.
    /// Set to `0` to route reads through the shared writer connection.
    pub reader_pool_size: usize,
    /// `PRAGMA busy_timeout` in milliseconds.
    pub busy_timeout_ms: u64,
    /// `PRAGMA cache_size` value (negative values specify KiB, e.g. `-2000` ≈ 2 MiB).
    pub cache_size_kib: i32,
    /// `PRAGMA mmap_size` in bytes. Applies to the connections that serve reads: the pooled
    /// readers, or the writer when `reader_pool_size` is `0`.
    pub mmap_size_bytes: u64,
    /// `PRAGMA journal_size_limit` in bytes for WAL truncation.
    pub journal_size_limit_bytes: u64,
    /// Prepared-statement LRU cache capacity per connection.
    pub stmt_cache_capacity: usize,
}

impl Default for SqlitePoolConfig {
    fn default() -> Self {
        Self {
            reader_pool_size: DEFAULT_READER_POOL_SIZE,
            busy_timeout_ms: DEFAULT_BUSY_TIMEOUT_MS,
            cache_size_kib: DEFAULT_CACHE_SIZE_KIB,
            mmap_size_bytes: DEFAULT_MMAP_SIZE_BYTES,
            journal_size_limit_bytes: DEFAULT_JOURNAL_SIZE_LIMIT_BYTES,
            stmt_cache_capacity: DEFAULT_STMT_CACHE_CAPACITY,
        }
    }
}

/// Internal backing strategy for [`ReadConnGuard`].
enum ReadConnInner<'a> {
    /// Dedicated read-only connection checked out from the WAL reader pool.
    Pooled {
        conn: Option<Connection>,
        pool: &'a Arc<Mutex<Vec<Connection>>>,
        max_size: usize,
    },
    /// Fallback guard locking the writer connection (used for `:memory:` or `reader_pool_size == 0`).
    SharedWriter(MutexGuard<'a, Connection>),
}

/// RAII read-only connection guard returned by [`SqlitePool::read_conn`].
///
/// Dereferences to [`rusqlite::Connection`]. When dropped, a pooled reader connection is
/// returned to the pool up to `reader_pool_size` (excess connections are closed cleanly).
pub struct ReadConnGuard<'a> {
    inner: ReadConnInner<'a>,
}

impl ReadConnGuard<'_> {
    /// Returns `true` when backed by a pooled read-only connection, or `false` when
    /// falling back to the shared writer connection (e.g. for `:memory:` databases).
    pub fn is_pooled(&self) -> bool {
        matches!(self.inner, ReadConnInner::Pooled { .. })
    }
}

impl Deref for ReadConnGuard<'_> {
    type Target = Connection;

    fn deref(&self) -> &Self::Target {
        match &self.inner {
            ReadConnInner::Pooled { conn, .. } => conn
                .as_ref()
                .expect("pooled reader connection available until Drop"),
            ReadConnInner::SharedWriter(guard) => guard,
        }
    }
}

impl Drop for ReadConnGuard<'_> {
    fn drop(&mut self) {
        if let ReadConnInner::Pooled {
            conn,
            pool,
            max_size,
        } = &mut self.inner
        {
            if let Some(c) = conn.take() {
                if let Ok(mut guard) = pool.lock() {
                    if guard.len() < *max_size {
                        guard.push(c);
                    }
                }
            }
        }
    }
}

/// Lightweight, cloneable SQLite WAL connection pool with a single serialized writer and a
/// bounded pool of concurrent read-only WAL readers.
#[derive(Clone)]
pub struct SqlitePool {
    path: PathBuf,
    // Fields drop in declaration order so the writer can checkpoint and remove WAL sidecars.
    readers: Option<Arc<Mutex<Vec<Connection>>>>,
    writer: Arc<Mutex<Connection>>,
    config: SqlitePoolConfig,
    in_memory: bool,
    readonly: bool,
}

impl std::fmt::Debug for SqlitePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlitePool")
            .field("path", &self.path)
            .field("in_memory", &self.in_memory)
            .field("readonly", &self.readonly)
            .field("reader_pool_size", &self.config.reader_pool_size)
            .finish()
    }
}

impl SqlitePool {
    /// Opens (or creates) a SQLite database at `path` using [`SqlitePoolConfig::default`].
    ///
    /// Creates missing parent directories automatically.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_config(path, SqlitePoolConfig::default())
    }

    /// Opens (or creates) a SQLite database at `path` with custom [`SqlitePoolConfig`].
    ///
    /// Creates missing parent directories automatically. Uses WAL by default. On supported
    /// Linux network filesystems, uses a rollback journal, disables mmap, and shares one connection.
    pub fn open_with_config(path: impl AsRef<Path>, mut cfg: SqlitePoolConfig) -> Result<Self> {
        let path = path.as_ref();
        #[cfg(unix)]
        let is_uri = path.as_os_str().as_encoded_bytes().starts_with(b"file:");
        #[cfg(not(unix))]
        let is_uri = false;
        if !is_uri {
            validate_db_header(path)?;
        }
        if let Some(parent) = path
            .parent()
            .filter(|p| !is_uri && !p.as_os_str().is_empty())
        {
            let mut dirs = fs::DirBuilder::new();
            dirs.recursive(true);
            #[cfg(unix)]
            dirs.mode(0o700);
            dirs.create(parent).with_context(|| {
                format!("Failed to create SQLite directory: {}", parent.display())
            })?;
        }
        let delete_journal =
            !is_uri && path != Path::new(":memory:") && is_network_filesystem(path);
        if delete_journal {
            cfg.mmap_size_bytes = 0;
            cfg.reader_pool_size = 0;
        }
        #[cfg(unix)]
        if !is_uri && !path.as_os_str().is_empty() && path != Path::new(":memory:") {
            restrict_db_files(path)?;
        }

        let conn = Connection::open(path)
            .with_context(|| format!("Failed to open SQLite database: {}", path.display()))?;
        #[cfg(unix)]
        if is_uri && !conn.is_readonly(rusqlite::MAIN_DB)? {
            // Let SQLite resolve URI names and options before touching the backing file.
            if let Some(filename) = conn.path().filter(|name| !name.is_empty()) {
                restrict_db_files(Path::new(filename))?;
            }
        }
        // Reads go through the mmap-backed reader pool, so a second mapping of the same file
        // on the writer would only inflate the process's mapped size.
        let mut writer_cfg = cfg.clone();
        if cfg.reader_pool_size > 0 {
            writer_cfg.mmap_size_bytes = 0;
        }
        apply_writer_pragmas_with_journal(&conn, &writer_cfg, delete_journal).with_context(
            || format!("Failed to apply SQLite writer PRAGMAs: {}", path.display()),
        )?;

        let readers = if cfg.reader_pool_size > 0 {
            Some(Arc::new(Mutex::new(Vec::with_capacity(
                cfg.reader_pool_size,
            ))))
        } else {
            None
        };

        Ok(Self {
            path: path.to_path_buf(),
            writer: Arc::new(Mutex::new(conn)),
            readers,
            config: cfg,
            in_memory: false,
            readonly: false,
        })
    }

    /// Opens an isolated in-memory SQLite database using [`SqlitePoolConfig::default`].
    ///
    /// [`Self::read_conn`] transparently falls back to the shared writer connection so
    /// production and test code share the exact same call sites.
    pub fn open_in_memory() -> Result<Self> {
        Self::open_in_memory_with_config(SqlitePoolConfig::default())
    }

    /// Opens an isolated in-memory SQLite database with custom [`SqlitePoolConfig`].
    pub fn open_in_memory_with_config(cfg: SqlitePoolConfig) -> Result<Self> {
        let conn = Connection::open_in_memory().context("Failed to open in-memory SQLite")?;
        apply_writer_pragmas(&conn, &cfg)
            .context("Failed to apply SQLite PRAGMAs to in-memory database")?;
        Ok(Self {
            path: PathBuf::from(":memory:"),
            writer: Arc::new(Mutex::new(conn)),
            readers: None,
            config: cfg,
            in_memory: true,
            readonly: false,
        })
    }

    /// Opens an existing SQLite database in read-only mode without creating a new file.
    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_readonly_with_config(path, SqlitePoolConfig::default())
    }

    /// Opens an existing SQLite database in read-only mode with custom [`SqlitePoolConfig`].
    /// On supported Linux network filesystems, disables mmap and shares one connection.
    pub fn open_readonly_with_config(
        path: impl AsRef<Path>,
        mut cfg: SqlitePoolConfig,
    ) -> Result<Self> {
        let path = path.as_ref();
        validate_db_header(path)?;
        if is_network_filesystem(path) {
            cfg.mmap_size_bytes = 0;
            cfg.reader_pool_size = 0;
        }
        let conn = open_reader_connection(path, &cfg)?;
        let readers = if cfg.reader_pool_size > 0 {
            Some(Arc::new(Mutex::new(Vec::with_capacity(
                cfg.reader_pool_size,
            ))))
        } else {
            None
        };
        Ok(Self {
            path: path.to_path_buf(),
            writer: Arc::new(Mutex::new(conn)),
            readers,
            config: cfg,
            in_memory: false,
            readonly: true,
        })
    }

    /// Path of the underlying database file (or `":memory:"` for in-memory pools).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Active [`SqlitePoolConfig`] for this pool.
    pub fn config(&self) -> &SqlitePoolConfig {
        &self.config
    }

    /// Returns `true` if this pool wraps an in-memory database.
    pub fn is_in_memory(&self) -> bool {
        self.in_memory
    }

    /// Returns `true` if this pool was opened via [`Self::open_readonly`].
    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Number of idle read-only connections currently cached in the reader pool.
    pub fn idle_reader_count(&self) -> usize {
        self.readers
            .as_ref()
            .and_then(|pool| pool.lock().ok().map(|g| g.len()))
            .unwrap_or(0)
    }

    /// Shared handle to the serialized writer connection mutex.
    pub fn writer(&self) -> &Arc<Mutex<Connection>> {
        &self.writer
    }

    /// Acquires exclusive access to the writer connection.
    ///
    /// Recovers the inner connection if the mutex was previously poisoned so callers can
    /// inspect or roll back state cleanly without panicking.
    pub fn write_conn(&self) -> MutexGuard<'_, Connection> {
        self.writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Acquires a read-only connection guard.
    ///
    /// For file-backed pools with `reader_pool_size > 0`, pops an idle reader from the pool
    /// or lazily opens a new `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` connection.
    /// For in-memory pools (or `reader_pool_size == 0`), locks the shared writer connection.
    pub fn read_conn(&self) -> Result<ReadConnGuard<'_>> {
        if let Some(pool) = &self.readers {
            let existing = {
                let mut guard = pool.lock().map_err(|_| {
                    anyhow!("Failed to acquire SQLite reader pool lock (poisoned mutex)")
                })?;
                guard.pop()
            };
            let conn = match existing {
                Some(c) => c,
                None => open_reader_connection(&self.path, &self.config)?,
            };
            Ok(ReadConnGuard {
                inner: ReadConnInner::Pooled {
                    conn: Some(conn),
                    pool,
                    max_size: self.config.reader_pool_size,
                },
            })
        } else {
            let guard = self.writer.lock().map_err(|_| {
                anyhow!("Failed to acquire SQLite connection lock (poisoned mutex)")
            })?;
            Ok(ReadConnGuard {
                inner: ReadConnInner::SharedWriter(guard),
            })
        }
    }

    /// Runs `PRAGMA optimize` (on read-write pools) and `PRAGMA shrink_memory` on the writer
    /// and every idle reader connection to release unused page-cache memory back to the OS.
    pub fn shrink_memory(&self) -> Result<()> {
        {
            let conn = self.writer.lock().map_err(|_| {
                anyhow!("Failed to acquire SQLite connection lock (poisoned mutex)")
            })?;
            if !self.readonly {
                conn.execute_batch("PRAGMA optimize;")
                    .context("Failed to run PRAGMA optimize")?;
            }
            conn.execute_batch("PRAGMA shrink_memory;")
                .context("Failed to run PRAGMA shrink_memory on writer")?;
        }
        if let Some(pool) = &self.readers {
            let guard = pool.lock().map_err(|_| {
                anyhow!("Failed to acquire SQLite reader pool lock (poisoned mutex)")
            })?;
            for reader in guard.iter() {
                reader
                    .execute_batch("PRAGMA shrink_memory;")
                    .context("Failed to run PRAGMA shrink_memory on reader")?;
            }
        }
        Ok(())
    }
}

fn validate_db_header(path: &Path) -> Result<()> {
    let Ok(metadata) = fs::metadata(path) else {
        return Ok(());
    };
    if path == Path::new(":memory:") || !metadata.is_file() || metadata.len() == 0 {
        return Ok(());
    }
    let mut journal = path.as_os_str().to_os_string();
    journal.push("-journal");
    if Path::new(&journal).try_exists()? {
        return Ok(());
    }

    if metadata.len() < 16 {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
            Some("file is not a database".into()),
        )
        .into());
    }

    // SQLite owns the descriptor to preserve existing POSIX locks. The immutable
    // connection reads page 1 from the main file without using the WAL.
    let mut uri = String::from("file:");
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.extend([
                '%',
                char::from(HEX[usize::from(byte >> 4)]),
                char::from(HEX[usize::from(byte & 0x0f)]),
            ]);
        }
    }
    uri.push_str("?immutable=1");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let probe = Connection::open_with_flags(uri, flags)?;
    probe.pragma_query_value(None, "schema_version", |row| row.get::<_, i64>(0))?;
    Ok(())
}

#[cfg(unix)]
fn restrict_db_files(path: &Path) -> Result<()> {
    use std::io::ErrorKind;

    // Closing a separate descriptor for an existing database can release SQLite's POSIX locks.
    if let Err(err) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        if err.kind() != ErrorKind::AlreadyExists {
            return Err(err)
                .with_context(|| format!("Failed to create SQLite file: {}", path.display()));
        }
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut target = path.as_os_str().to_os_string();
        target.push(suffix);
        let target = Path::new(&target);
        let restricted = fs::metadata(target).and_then(|meta| {
            if !meta.is_file() {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidInput,
                    "not a regular file",
                ));
            }
            fs::set_permissions(target, fs::Permissions::from_mode(0o600))
        });
        match restricted {
            Err(err) if !suffix.is_empty() && err.kind() == ErrorKind::NotFound => {}
            result => result
                .with_context(|| format!("Failed to restrict SQLite file: {}", target.display()))?,
        }
    }
    Ok(())
}

fn open_reader_connection(path: &Path, cfg: &SqlitePoolConfig) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)
        .with_context(|| format!("Failed to open SQLite reader: {}", path.display()))?;
    apply_reader_pragmas(&conn, cfg)
        .with_context(|| format!("Failed to apply SQLite reader PRAGMAs: {}", path.display()))?;
    Ok(conn)
}
