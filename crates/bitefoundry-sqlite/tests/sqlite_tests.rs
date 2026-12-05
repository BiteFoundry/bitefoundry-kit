use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Barrier,
    },
    thread,
};

use bitefoundry_sqlite::{
    build_contextual_snippet, build_fts5_query, column_exists, contains_cjk, ensure_fts5_table,
    escape_like, is_corruption_error, run_migrations, set_user_version, should_use_like_fallback,
    table_exists, user_version, FtsTokenizer, SqlitePool, SqlitePoolConfig,
    DEFAULT_READER_POOL_SIZE,
};
use rusqlite::params;
use tempfile::tempdir;

#[test]
fn dropping_pool_checkpoints_wal_after_closing_idle_readers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("app.db");
    let wal = dir.path().join("app.db-wal");
    let shm = dir.path().join("app.db-shm");
    let pool = SqlitePool::open(&path).unwrap();
    pool.write_conn()
        .execute_batch("CREATE TABLE entries (id INTEGER); INSERT INTO entries VALUES (42);")
        .unwrap();
    let read_id = |conn: &rusqlite::Connection| {
        conn.query_row("SELECT id FROM entries", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(read_id(&pool.read_conn().unwrap()), 42);
    assert_eq!(pool.idle_reader_count(), 1);
    assert!(wal.exists() && shm.exists());
    drop(pool);
    assert!(!wal.exists() && !shm.exists());
    assert_eq!(read_id(&rusqlite::Connection::open(&path).unwrap()), 42);
}

#[test]
fn corrupt_database_header_is_rejected_even_with_a_valid_wal() {
    let dir = tempdir().unwrap();
    let source = SqlitePool::open(dir.path().join("source.db")).unwrap();
    source
        .write_conn()
        .execute_batch("CREATE TABLE entries (id INTEGER); INSERT INTO entries VALUES (42);")
        .unwrap();
    let wal = fs::read(dir.path().join("source.db-wal")).unwrap();
    assert!(wal.len() > 32);

    for (name, corrupt) in [
        ("zero", vec![0; 4096]),
        ("garbage", vec![b'x'; 4_700]),
        ("short", b"SQLite format 3".to_vec()),
    ] {
        let name = format!("{name}#%.db");
        let path = dir.path().join(&name);
        fs::write(&path, corrupt).unwrap();
        fs::write(dir.path().join(format!("{name}-wal")), &wal).unwrap();

        for error in [
            SqlitePool::open(&path).unwrap_err(),
            SqlitePool::open_readonly(&path).unwrap_err(),
        ] {
            assert!(is_corruption_error(&error), "{name}: {error:#}");
            assert_eq!(
                error
                    .downcast_ref::<rusqlite::Error>()
                    .unwrap()
                    .sqlite_error_code(),
                Some(rusqlite::ErrorCode::NotADatabase),
                "{name}: {error:#}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn opening_readonly_pool_preserves_existing_posix_read_lock() {
    use std::{env, process::Command, time::Duration};

    const CHILD_DB: &str = "BITEFOUNDRY_SQLITE_LOCK_TEST_DB";
    if let Some(path) = env::var_os(CHILD_DB) {
        let writer = rusqlite::Connection::open(path).unwrap();
        writer.busy_timeout(Duration::ZERO).unwrap();
        let error = writer.execute_batch("BEGIN EXCLUSIVE;").unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        return;
    }

    let dir = tempdir().unwrap();
    let path = dir.path().join("app #?%25.db");
    let reader = rusqlite::Connection::open(&path).unwrap();
    reader
        .execute_batch("PRAGMA journal_mode=DELETE; CREATE TABLE entries (id INTEGER); BEGIN;")
        .unwrap();
    let count: i64 = reader
        .query_row("SELECT count(*) FROM entries", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 0);

    let assert_exclusive_writer_is_blocked = || {
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "opening_readonly_pool_preserves_existing_posix_read_lock",
                "--nocapture",
            ])
            .env(CHILD_DB, &path)
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "child stdout:\n{}\nchild stderr:\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    };
    assert_exclusive_writer_is_blocked();
    drop(SqlitePool::open_readonly(&path).unwrap());
    assert_exclusive_writer_is_blocked();
}

#[cfg(unix)]
fn unix_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn writer_creates_private_database_sidecars_and_parent() {
    let dir = tempdir().unwrap();
    let parent = dir.path().join("nested");
    let pool = SqlitePool::open(parent.join("app.db")).unwrap();
    pool.write_conn()
        .execute_batch("CREATE TABLE entries (id INTEGER); INSERT INTO entries VALUES (1);")
        .unwrap();
    assert_eq!(unix_mode(&parent), 0o700);
    for name in ["app.db", "app.db-wal", "app.db-shm"] {
        assert_eq!(unix_mode(&parent.join(name)), 0o600, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn writer_restricts_existing_database_and_sidecars_but_preserves_parent_and_data() {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    fs::set_permissions(dir.path(), Permissions::from_mode(0o755)).unwrap();
    let path = dir.path().join("app.db");
    let existing = rusqlite::Connection::open(&path).unwrap();
    existing
        .execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE entries (id INTEGER); INSERT INTO entries VALUES (7);")
        .unwrap();
    for name in ["app.db", "app.db-wal", "app.db-shm"] {
        fs::set_permissions(dir.path().join(name), Permissions::from_mode(0o644)).unwrap();
    }
    let reader = SqlitePool::open_readonly(&path).unwrap();
    assert_eq!(unix_mode(&path), 0o644);
    let pool = SqlitePool::open(&path).unwrap();

    let id: i64 = pool
        .write_conn()
        .query_row("SELECT id FROM entries", [], |row| row.get(0))
        .unwrap();
    assert_eq!(id, 7);
    assert_eq!(unix_mode(dir.path()), 0o755);
    for name in ["app.db", "app.db-wal", "app.db-shm"] {
        assert_eq!(unix_mode(&dir.path().join(name)), 0o600, "{name}");
    }
    drop(reader);
}

#[cfg(unix)]
#[test]
fn writer_resolves_uri_paths_through_sqlite() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("app.db");
    let uri = format!("file:{}?mode=rwc", path.display());
    let pool = SqlitePool::open(uri).unwrap();
    pool.write_conn()
        .execute_batch("CREATE TABLE entries (id INTEGER);")
        .unwrap();
    assert_eq!(unix_mode(&path), 0o600);

    let in_memory_uri = format!("file:{}/memory.db?mode=memory", dir.path().display());
    SqlitePool::open(in_memory_uri).unwrap();
    assert!(!dir.path().join("memory.db").exists());
}

#[test]
fn file_backed_pool_pragmas_concurrent_readers_and_raii_return() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("nested").join("app.db");

    let cfg = SqlitePoolConfig {
        reader_pool_size: 2,
        ..SqlitePoolConfig::default()
    };
    let pool = SqlitePool::open_with_config(&db_path, cfg).unwrap();
    assert_eq!(pool.path(), db_path.as_path());
    assert!(!pool.is_in_memory());
    assert!(!pool.is_readonly());
    assert_eq!(pool.idle_reader_count(), 0);
    assert_eq!(DEFAULT_READER_POOL_SIZE, 2);

    // Verify writer PRAGMAs and seed rows
    {
        let conn = pool.write_conn();
        let journal: String = conn
            .query_row("PRAGMA journal_mode;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(journal.to_ascii_lowercase(), "wal");
        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        let cache: i32 = conn
            .query_row("PRAGMA cache_size;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(cache, -2000);
        let timeout: i64 = conn
            .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, 5000);

        conn.execute_batch(
            "CREATE TABLE items (id INTEGER PRIMARY KEY, label TEXT NOT NULL);
             INSERT INTO items (id, label) VALUES (1, 'alpha'), (2, 'beta'), (3, 'gamma');",
        )
        .unwrap();
    }

    // Acquire a single reader: pooled, query_only = ON, returned to pool on Drop
    {
        let r = pool.read_conn().unwrap();
        assert!(r.is_pooled());
        let count: i64 = r
            .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 3);
        let write_err = r.execute("INSERT INTO items (id, label) VALUES (99, 'fail')", []);
        assert!(write_err.is_err(), "reader connection must be read-only");
    }
    assert_eq!(pool.idle_reader_count(), 1);

    // Hold 4 concurrent readers across threads when reader_pool_size == 2;
    // all 4 succeed concurrently, and after drop at most 2 idle readers are retained.
    let barrier = Arc::new(Barrier::new(4));
    let mut handles = Vec::new();
    for tid in 0..4 {
        let p = pool.clone();
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let guard = p.read_conn().unwrap();
            assert!(guard.is_pooled());
            b.wait();
            let count: i64 = guard
                .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
                .unwrap();
            assert_eq!(count, 3, "thread {tid} should observe committed rows");
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(
        pool.idle_reader_count(),
        2,
        "idle reader pool must be bounded to reader_pool_size"
    );

    pool.shrink_memory().unwrap();
    assert_eq!(pool.idle_reader_count(), 0);
    let count: i64 = pool
        .read_conn()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM items", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 3);
}

#[test]
fn concurrent_opens_while_writing_never_return_sqlite_busy() {
    const THREADS: usize = 8;
    const ROUNDS: usize = 20;
    let dir = tempdir().unwrap();
    let path = dir.path().join("shared.db");
    let barrier = Arc::new(Barrier::new(THREADS));
    let busy = Arc::new(AtomicUsize::new(0));
    let workers: Vec<_> = (0..THREADS)
        .map(|tid| {
            let (path, barrier, busy) = (path.clone(), Arc::clone(&barrier), Arc::clone(&busy));
            thread::spawn(move || {
                barrier.wait();
                for round in 0..ROUNDS {
                    let written = SqlitePool::open(&path).and_then(|pool| {
                        pool.write_conn().execute_batch(&format!(
                            "CREATE TABLE IF NOT EXISTS hits (tid INTEGER, round INTEGER);
                             INSERT INTO hits VALUES ({tid}, {round});"
                        ))?;
                        Ok(())
                    });
                    match written {
                        Err(err)
                            if err
                                .downcast_ref::<rusqlite::Error>()
                                .and_then(rusqlite::Error::sqlite_error_code)
                                == Some(rusqlite::ErrorCode::DatabaseBusy) =>
                        {
                            busy.fetch_add(1, Ordering::SeqCst);
                        }
                        other => other.unwrap(),
                    }
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }

    assert_eq!(busy.load(Ordering::SeqCst), 0, "SQLITE_BUSY failures");
    let rows: i64 = SqlitePool::open(&path)
        .unwrap()
        .write_conn()
        .query_row("SELECT COUNT(*) FROM hits", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, (THREADS * ROUNDS) as i64);
}

#[test]
fn in_memory_pool_falls_back_to_shared_writer() {
    let pool = SqlitePool::open_in_memory().unwrap();
    assert!(pool.is_in_memory());
    assert!(!pool.is_readonly());
    assert_eq!(pool.path(), Path::new(":memory:"));
    assert_eq!(pool.idle_reader_count(), 0);

    {
        let conn = pool.write_conn();
        conn.execute_batch(
            "CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL);
             INSERT INTO notes (id, title) VALUES (1, 'hello');",
        )
        .unwrap();
    }

    {
        let reader = pool.read_conn().unwrap();
        assert!(!reader.is_pooled());
        let title: String = reader
            .query_row("SELECT title FROM notes WHERE id = 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "hello");
    }
    assert_eq!(pool.idle_reader_count(), 0);
    pool.shrink_memory().unwrap();
}

#[test]
fn zero_reader_pool_size_uses_shared_writer() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("single.db");
    let cfg = SqlitePoolConfig {
        reader_pool_size: 0,
        ..SqlitePoolConfig::default()
    };
    let pool = SqlitePool::open_with_config(&db_path, cfg).unwrap();
    pool.write_conn()
        .execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (42);")
        .unwrap();

    let reader = pool.read_conn().unwrap();
    assert!(!reader.is_pooled());
    let val: i64 = reader
        .query_row("SELECT x FROM t", [], |r| r.get(0))
        .unwrap();
    assert_eq!(val, 42);
}

#[test]
fn open_readonly_rejects_missing_file_and_blocks_writes() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("does_not_exist.db");
    assert!(SqlitePool::open_readonly(&missing).is_err());
    assert!(
        !missing.exists(),
        "open_readonly must not create an empty DB file"
    );

    let db_path = dir.path().join("existing.db");
    {
        let rw = SqlitePool::open(&db_path).unwrap();
        rw.write_conn()
            .execute_batch(
                "CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);
                 INSERT INTO kv (k, v) VALUES ('env', 'prod');",
            )
            .unwrap();
    }

    let ro = SqlitePool::open_readonly(&db_path).unwrap();
    assert!(ro.is_readonly());
    assert!(!ro.is_in_memory());

    {
        let r = ro.read_conn().unwrap();
        let v: String = r
            .query_row("SELECT v FROM kv WHERE k = 'env'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(v, "prod");
    }
    {
        let w = ro.write_conn();
        let err = w.execute("INSERT INTO kv (k, v) VALUES ('k2', 'v2')", []);
        assert!(err.is_err(), "readonly pool must reject writes");
    }

    ro.shrink_memory().unwrap();
}

#[test]
fn schema_introspection_and_idempotent_migrations() {
    static V1_RUNS: AtomicUsize = AtomicUsize::new(0);
    static V2_RUNS: AtomicUsize = AtomicUsize::new(0);

    fn mig_v1(tx: &rusqlite::Transaction<'_>) -> anyhow::Result<()> {
        V1_RUNS.fetch_add(1, Ordering::SeqCst);
        tx.execute_batch("CREATE TABLE accounts (id INTEGER PRIMARY KEY, name TEXT NOT NULL);")?;
        Ok(())
    }

    fn mig_v2(tx: &rusqlite::Transaction<'_>) -> anyhow::Result<()> {
        V2_RUNS.fetch_add(1, Ordering::SeqCst);
        tx.execute_batch("ALTER TABLE accounts ADD COLUMN email TEXT NOT NULL DEFAULT '';")?;
        Ok(())
    }

    let pool = SqlitePool::open_in_memory().unwrap();
    let mut conn = pool.write_conn();
    assert_eq!(user_version(&conn).unwrap(), 0);
    assert!(!table_exists(&conn, "accounts").unwrap());
    assert!(!column_exists(&conn, "accounts", "name").unwrap());
    // Ensure quote characters in table name never cause SQL errors (parameter-bound)
    assert!(!column_exists(&conn, "bad'table\"name", "id").unwrap());

    // Pass migrations intentionally out of order; run_migrations sorts ascending.
    let v = run_migrations(&mut conn, &[(2, mig_v2), (1, mig_v1)]).unwrap();
    assert_eq!(v, 2);
    assert_eq!(user_version(&conn).unwrap(), 2);
    assert_eq!(V1_RUNS.load(Ordering::SeqCst), 1);
    assert_eq!(V2_RUNS.load(Ordering::SeqCst), 1);
    assert!(table_exists(&conn, "accounts").unwrap());
    assert!(column_exists(&conn, "accounts", "name").unwrap());
    assert!(column_exists(&conn, "accounts", "email").unwrap());
    assert!(!column_exists(&conn, "accounts", "missing").unwrap());

    // Re-running is strictly idempotent
    let v_again = run_migrations(&mut conn, &[(1, mig_v1), (2, mig_v2)]).unwrap();
    assert_eq!(v_again, 2);
    assert_eq!(V1_RUNS.load(Ordering::SeqCst), 1);
    assert_eq!(V2_RUNS.load(Ordering::SeqCst), 1);

    // Direct set_user_version roundtrip
    set_user_version(&conn, 7).unwrap();
    assert_eq!(user_version(&conn).unwrap(), 7);
}

#[test]
fn migrations_rollback_on_failure_and_reject_invalid_versions() {
    fn ok_v1(tx: &rusqlite::Transaction<'_>) -> anyhow::Result<()> {
        tx.execute_batch("CREATE TABLE t1 (id INTEGER PRIMARY KEY);")?;
        Ok(())
    }
    fn failing_v2(tx: &rusqlite::Transaction<'_>) -> anyhow::Result<()> {
        tx.execute_batch("CREATE TABLE t2 (id INTEGER PRIMARY KEY);")?;
        anyhow::bail!("simulated migration v2 failure");
    }

    let pool = SqlitePool::open_in_memory().unwrap();
    let mut conn = pool.write_conn();

    assert!(run_migrations(&mut conn, &[(0, ok_v1)]).is_err());
    assert!(run_migrations(&mut conn, &[(1, ok_v1), (1, ok_v1)]).is_err());

    let err = run_migrations(&mut conn, &[(1, ok_v1), (2, failing_v2)]);
    assert!(err.is_err());
    assert_eq!(user_version(&conn).unwrap(), 1);
    assert!(table_exists(&conn, "t1").unwrap());
    assert!(
        !table_exists(&conn, "t2").unwrap(),
        "failed migration v2 must roll back completely"
    );
}

#[test]
fn fts5_setup_query_punctuation_safety_and_external_content() {
    let pool = SqlitePool::open_in_memory().unwrap();
    let conn = pool.write_conn();

    // Validation errors on empty arguments
    assert!(ensure_fts5_table(&conn, "", &["body"], None, None).is_err());
    assert!(ensure_fts5_table(&conn, "bad_fts", &[], None, None).is_err());

    // 1. Standalone FTS5 table (trigram with bundled SQLite)
    let tok = ensure_fts5_table(
        &conn,
        "messages_fts",
        &["msg_key UNINDEXED", "author_name", "body_plain"],
        None,
        None,
    )
    .unwrap();
    assert_eq!(tok, FtsTokenizer::Trigram);
    assert_eq!(tok.as_sql(), "trigram");
    assert!(table_exists(&conn, "messages_fts").unwrap());

    // Calling again preserves detected tokenizer
    assert_eq!(
        ensure_fts5_table(
            &conn,
            "messages_fts",
            &["msg_key UNINDEXED", "author_name", "body_plain"],
            None,
            None,
        )
        .unwrap(),
        FtsTokenizer::Trigram
    );

    conn.execute(
        "INSERT INTO messages_fts (msg_key, author_name, body_plain) VALUES (?1, ?2, ?3)",
        params!["m1", "Alice", "Kubernetes rollout 회의록 정리 완료"],
    )
    .unwrap();

    // 2. Pre-existing unicode61 table is preserved and accurately detected
    conn.execute_batch(
        "CREATE VIRTUAL TABLE legacy_fts USING fts5(body_plain, tokenize='unicode61');
         INSERT INTO legacy_fts (body_plain) VALUES ('Kubernetes rollout 회의록 정리');",
    )
    .unwrap();
    let detected = ensure_fts5_table(&conn, "legacy_fts", &["body_plain"], None, None).unwrap();
    assert_eq!(detected, FtsTokenizer::Unicode61);
    assert_eq!(detected.as_sql(), "unicode61");

    // 3. External-content FTS5 table
    conn.execute_batch(
        "CREATE TABLE docs (id INTEGER PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL);
         INSERT INTO docs (id, title, body) VALUES (10, 'Guide', 'SQLite WAL tuning');",
    )
    .unwrap();
    let ext_tok = ensure_fts5_table(
        &conn,
        "docs_fts",
        &["title", "body"],
        Some("docs"),
        Some("id"),
    )
    .unwrap();
    assert_eq!(ext_tok, FtsTokenizer::Trigram);
    conn.execute_batch("INSERT INTO docs_fts(docs_fts) VALUES('rebuild');")
        .unwrap();
    let ext_hits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM docs_fts WHERE docs_fts MATCH ?1",
            [build_fts5_query("SQLite tuning").unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ext_hits, 1);

    // 4. Punctuation / operator stress test against BOTH trigram and unicode61 FTS5 tables
    assert_eq!(build_fts5_query(""), None);
    assert_eq!(build_fts5_query("   \t\n  "), None);
    assert_eq!(build_fts5_query("\0"), None);

    let tricky_inputs = [
        "Kubernetes",
        "회의록",
        "foo:bar",
        "AND OR NOT NEAR",
        "a*b^c",
        "(hello) -world +test",
        "\"unterminated quote",
        "\"\"\"",
        "C++ / Rust_2026",
        "100% _wildcard_ \\slash\\",
        "---",
        "hello\0world",
    ];
    for raw in tricky_inputs {
        let q = build_fts5_query(raw).unwrap();
        let trigram_res: rusqlite::Result<i64> = conn.query_row(
            "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH ?1",
            [&q],
            |r| r.get(0),
        );
        assert!(
            trigram_res.is_ok(),
            "trigram MATCH failed for raw={raw:?} query={q:?}: {trigram_res:?}"
        );
        let unicode_res: rusqlite::Result<i64> = conn.query_row(
            "SELECT COUNT(*) FROM legacy_fts WHERE legacy_fts MATCH ?1",
            [&q],
            |r| r.get(0),
        );
        assert!(
            unicode_res.is_ok(),
            "unicode61 MATCH failed for raw={raw:?} query={q:?}: {unicode_res:?}"
        );
    }

    // Verify real match count for Korean 3-char query on trigram table
    let ko_hits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH ?1",
            [build_fts5_query("회의록").unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ko_hits, 1);
}

#[test]
fn escape_like_cjk_detection_and_like_fallback_heuristics() {
    assert_eq!(escape_like(r"100%_a\b"), r"100\%\_a\\b");

    // Verify escape_like in real SQLite LIKE ESCAPE '\' query
    let pool = SqlitePool::open_in_memory().unwrap();
    let conn = pool.write_conn();
    conn.execute_batch(
        "CREATE TABLE samples (val TEXT NOT NULL);
         INSERT INTO samples VALUES ('100%_done'), ('1000Xdone');",
    )
    .unwrap();
    let pattern = format!("%{}%", escape_like("100%_"));
    let matched: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM samples WHERE val LIKE ?1 ESCAPE '\\'",
            [pattern],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(matched, 1);

    // CJK detection
    assert!(contains_cjk("안녕하세요"));
    assert!(contains_cjk("ㄱㄴㄷ"));
    assert!(contains_cjk("東京"));
    assert!(contains_cjk("ひらがな"));
    assert!(contains_cjk("カタカナ"));
    assert!(!contains_cjk("Hello Rust 123 🚀"));
    assert!(!contains_cjk(""));

    // should_use_like_fallback
    assert!(!should_use_like_fallback("", FtsTokenizer::Trigram));
    assert!(!should_use_like_fallback("   ", FtsTokenizer::Unicode61));

    assert!(should_use_like_fallback("a", FtsTokenizer::Trigram));
    assert!(should_use_like_fallback("go", FtsTokenizer::Trigram));
    assert!(should_use_like_fallback("rust ai", FtsTokenizer::Trigram));
    assert!(!should_use_like_fallback("rust", FtsTokenizer::Trigram));
    assert!(!should_use_like_fallback(
        "hello world",
        FtsTokenizer::Trigram
    ));
    assert!(should_use_like_fallback("회의", FtsTokenizer::Trigram));
    assert!(!should_use_like_fallback("회의록", FtsTokenizer::Trigram));

    assert!(!should_use_like_fallback("go", FtsTokenizer::Unicode61));
    assert!(!should_use_like_fallback("rust", FtsTokenizer::Unicode61));
    assert!(should_use_like_fallback("안", FtsTokenizer::Unicode61));
    assert!(should_use_like_fallback("회의", FtsTokenizer::Unicode61));
    assert!(should_use_like_fallback(
        "test 회의",
        FtsTokenizer::Unicode61
    ));
    assert!(!should_use_like_fallback("회의록", FtsTokenizer::Unicode61));
}

#[test]
fn contextual_snippet_handles_ascii_cjk_emoji_and_case_folding() {
    assert_eq!(build_contextual_snippet("hello world", "hello", 0), "");
    assert_eq!(
        build_contextual_snippet("  hello\n\tworld  ", "world", 50),
        "hello world"
    );

    // Centers around match in long ASCII text
    let long_ascii = format!(
        "{} target_keyword {}",
        "alpha ".repeat(20),
        "omega ".repeat(20)
    );
    let snip = build_contextual_snippet(&long_ascii, "TARGET_KEYWORD", 40);
    assert!(snip.starts_with('…'));
    assert!(snip.ends_with('…'));
    assert!(snip.contains("target_keyword"));

    // Multi-byte Korean + Japanese + emoji UTF-8 boundary safety
    let long_cjk = format!(
        "{} 핵심회의록🚀정리 {}",
        "가나다라마바사아자차 ".repeat(8),
        "日本語テスト項目 ".repeat(8)
    );
    let cjk_snip = build_contextual_snippet(&long_cjk, "핵심회의록", 24);
    assert!(cjk_snip.contains("핵심회의록"));
    assert!(cjk_snip.starts_with('…'));
    assert!(cjk_snip.ends_with('…'));

    // Multi-char lowercase expansion ('İ' -> "i\u{307}") must never panic on char boundaries
    let turkish = format!("{} İstanbul_target {}", "İ".repeat(40), "end ".repeat(20));
    let tr_snip = build_contextual_snippet(&turkish, "target", 20);
    assert!(!tr_snip.is_empty());

    // Falls back to individual token match when full query isn't contiguous
    let multi = format!(
        "{} alpha {} beta {}",
        "x ".repeat(30),
        "y ".repeat(5),
        "z ".repeat(30)
    );
    let multi_snip = build_contextual_snippet(&multi, "nonexistent beta", 24);
    assert!(multi_snip.contains("beta"));

    // No match returns prefix with trailing ellipsis; match at very end has only leading ellipsis
    let no_match = build_contextual_snippet(&"word ".repeat(30), "absent", 20);
    assert!(!no_match.starts_with('…'));
    assert!(no_match.ends_with('…'));

    let end_text = format!("{} final_anchor", "prefix ".repeat(20));
    let end_snip = build_contextual_snippet(&end_text, "final_anchor", 24);
    assert!(end_snip.starts_with('…'));
    assert!(!end_snip.ends_with('…'));
    assert!(end_snip.contains("final_anchor"));
}

/// The pre-windowing implementation, kept as the behavioral reference for the snippet tests.
fn reference_snippet(text: &str, query: &str, max_chars: usize) -> String {
    let source = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let total_chars = source.chars().count();
    if max_chars == 0 || total_chars <= max_chars {
        return if max_chars == 0 {
            String::new()
        } else {
            source
        };
    }
    let query_lower = query.trim().to_lowercase();
    let source_lower = source.to_lowercase();
    let char_pos = |needle: &str| {
        (!needle.is_empty())
            .then(|| source_lower.find(needle))
            .flatten()
            .map(|byte| source_lower[..byte].chars().count())
    };
    let match_idx = char_pos(&query_lower)
        .or_else(|| query_lower.split_whitespace().filter_map(char_pos).min())
        .unwrap_or(0)
        .min(total_chars - 1);
    let mut start = match_idx.saturating_sub(max_chars / 2);
    let end = (start + max_chars).min(total_chars);
    if end - start < max_chars {
        start = end.saturating_sub(max_chars);
    }
    let window: String = source.chars().skip(start).take(end - start).collect();
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    out.push_str(window.trim());
    if end < total_chars {
        out.push('…');
    }
    out
}

#[test]
fn contextual_snippet_matches_reference_across_positions_scripts_and_widths() {
    let filler = "lorem ipsum   dolor\tsit amet,\nconsectetur  adipiscing elit ";
    let korean = "가나다라 마바사  아자차카\n타파하 회의록 정리 ";
    let texts = [
        format!("NEEDLE at start {}", filler.repeat(12)),
        format!("{} mid Needle here {}", filler.repeat(9), filler.repeat(9)),
        format!("  {}\n\n the end needle", filler.repeat(15)),
        format!(
            "{}nee\n dle split by whitespace {}",
            filler.repeat(6),
            filler.repeat(6)
        ),
        format!(
            "{} 핵심  회의록🚀 요약 {}",
            korean.repeat(10),
            korean.repeat(10)
        ),
        format!(
            "{} alpha {} beta {}",
            "x ".repeat(40),
            "y ".repeat(7),
            "z ".repeat(40)
        ),
        filler.repeat(4),
        "short   text\n".to_string(),
        "   \n\t ".to_string(),
    ];
    let queries = [
        "needle",
        "NEEDLE at",
        "mid needle",
        "the  end",
        "nee dle",
        "핵심 회의록",
        "회의록🚀",
        "missing beta",
        "absent",
        "amet,",
        "  ",
        "",
    ];
    for text in &texts {
        for query in queries {
            for max_chars in [1, 2, 7, 24, 40, 200, 5000] {
                assert_eq!(
                    build_contextual_snippet(text, query, max_chars),
                    reference_snippet(text, query, max_chars),
                    "text={text:?} query={query:?} max_chars={max_chars}"
                );
            }
        }
    }
}

#[test]
fn contextual_snippet_on_100kb_body_stays_windowed_and_fast() {
    let mut body = "회의록 본문 line of ordinary body text.\n".repeat(2_600);
    assert!(body.len() > 100 * 1024);
    body.push_str("the Final_Anchor sits at the very end");

    let started = std::time::Instant::now();
    let snip = build_contextual_snippet(&body, "final_anchor", 80);
    let missing = build_contextual_snippet(&body, "not-in-the-body", 80);
    let elapsed = started.elapsed();

    assert_eq!(snip, reference_snippet(&body, "final_anchor", 80));
    assert!(snip.starts_with('…') && snip.contains("Final_Anchor"));
    assert_eq!(snip.chars().count(), 81);
    assert!(missing.starts_with("회의록 본문") && missing.ends_with('…'));
    assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
}

#[test]
fn lean_defaults_writer_without_mmap_and_soft_heap_limit() {
    let cfg = SqlitePoolConfig::default();
    assert_eq!(cfg.reader_pool_size, 2);
    assert_eq!(cfg.cache_size_kib, -2_000);
    assert_eq!(cfg.mmap_size_bytes, 32 * 1024 * 1024);

    let dir = tempdir().unwrap();
    let pool = SqlitePool::open(dir.path().join("lean.db")).unwrap();
    let pragma = |conn: &rusqlite::Connection, name: &str| -> i64 {
        conn.query_row(&format!("PRAGMA {name};"), [], |r| r.get(0))
            .unwrap()
    };
    {
        let writer = pool.write_conn();
        assert_eq!(pragma(&writer, "cache_size"), -2_000);
        assert_eq!(pragma(&writer, "mmap_size"), 0);
        assert_eq!(pragma(&writer, "soft_heap_limit"), 32 * 1024 * 1024);
        writer
            .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY);")
            .unwrap();
    }
    let reader = pool.read_conn().unwrap();
    assert!(reader.is_pooled());
    assert_eq!(pragma(&reader, "cache_size"), -2_000);
    assert_eq!(pragma(&reader, "soft_heap_limit"), 32 * 1024 * 1024);
    drop(reader);

    // Without a reader pool the writer serves reads, so it keeps the configured mmap.
    let solo = SqlitePool::open_with_config(
        dir.path().join("solo.db"),
        SqlitePoolConfig {
            reader_pool_size: 0,
            mmap_size_bytes: 1024 * 1024,
            ..SqlitePoolConfig::default()
        },
    )
    .unwrap();
    assert_eq!(pragma(&solo.write_conn(), "mmap_size"), 1024 * 1024);
}

#[test]
fn direct_pragma_helpers_and_contentless_fts5() {
    use bitefoundry_sqlite::{apply_reader_pragmas, apply_writer_pragmas};

    let cfg = SqlitePoolConfig {
        busy_timeout_ms: 2_500,
        cache_size_kib: -4_000,
        stmt_cache_capacity: 32,
        ..SqlitePoolConfig::default()
    };

    let conn = rusqlite::Connection::open_in_memory().unwrap();
    apply_writer_pragmas(&conn, &cfg).unwrap();
    let timeout: i64 = conn
        .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(timeout, 2_500);
    let cache: i32 = conn
        .query_row("PRAGMA cache_size;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cache, -4_000);

    // Contentless FTS5 table (`content=''`)
    let tok = ensure_fts5_table(&conn, "cl_fts", &["body"], Some(""), None).unwrap();
    assert_eq!(tok, FtsTokenizer::Trigram);
    conn.execute(
        "INSERT INTO cl_fts (rowid, body) VALUES (1, 'contentless search')",
        [],
    )
    .unwrap();
    let rowid: i64 = conn
        .query_row(
            "SELECT rowid FROM cl_fts WHERE cl_fts MATCH ?1",
            [build_fts5_query("contentless").unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(rowid, 1);

    // Reader pragmas enforce query_only = ON
    apply_reader_pragmas(&conn, &cfg).unwrap();
    let qonly: i64 = conn
        .query_row("PRAGMA query_only;", [], |r| r.get(0))
        .unwrap();
    assert_eq!(qonly, 1);
    assert!(conn
        .execute("INSERT INTO cl_fts (rowid, body) VALUES (2, 'blocked')", [])
        .is_err());
}

#[test]
fn pool_accessors_and_debug_format() {
    let custom = SqlitePoolConfig {
        busy_timeout_ms: 3_000,
        ..SqlitePoolConfig::default()
    };
    let pool = SqlitePool::open_in_memory_with_config(custom.clone()).unwrap();
    assert_eq!(pool.config(), &custom);
    assert!(format!("{pool:?}").contains("SqlitePool"));
    assert!(pool.writer().lock().is_ok());

    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ro_cfg.db");
    let _rw = SqlitePool::open(&db_path).unwrap();
    let ro = SqlitePool::open_readonly_with_config(&db_path, custom.clone()).unwrap();
    assert_eq!(ro.config(), &custom);
    assert!(ro.is_readonly());
}
