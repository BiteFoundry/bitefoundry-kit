use std::path::Path;

use anyhow::Result;
use bitefoundry_sqlite::{run_migrations, SqlitePool};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: i64,
    pub title: String,
    pub body: String,
}

/// Why [`DemoStore::create`] failed: bad caller input or a storage failure.
#[derive(Debug)]
pub enum CreateError {
    EmptyTitle,
    Storage(anyhow::Error),
}

#[derive(Clone, Debug)]
pub struct DemoStore {
    pool: SqlitePool,
}

impl DemoStore {
    pub fn in_memory() -> Result<Self> {
        Self::init(SqlitePool::open_in_memory()?)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(SqlitePool::open(path)?)
    }

    fn init(pool: SqlitePool) -> Result<Self> {
        {
            let mut conn = pool.write_conn();
            run_migrations(
                &mut conn,
                &[(1, |tx| {
                    tx.execute_batch(
                        "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, body TEXT NOT NULL);
                         INSERT INTO items (title, body) VALUES
                           ('Welcome to bitefoundry-kit', 'Zero-auth 4-in-1 starter skeleton.'),
                           ('Inspect CLI & HTTP', 'Run list --json or serve on 127.0.0.1.'),
                           ('Try MCP & TUI', 'Run mcp --read-only or launch tui.');",
                    )?;
                    Ok(())
                })],
            )?;
        }
        Ok(Self { pool })
    }

    pub fn list(&self) -> Result<Vec<Item>> {
        let conn = self.pool.read_conn()?;
        let mut stmt = conn.prepare("SELECT id, title, body FROM items ORDER BY id")?;
        let rows = stmt.query_map((), |r| {
            Ok(Item {
                id: r.get(0)?,
                title: r.get(1)?,
                body: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    pub fn get(&self, id: i64) -> Result<Option<Item>> {
        let conn = self.pool.read_conn()?;
        let mut stmt = conn.prepare("SELECT id, title, body FROM items WHERE id = ?1")?;
        let mut rows = stmt.query([id])?;
        Ok(match rows.next()? {
            Some(r) => Some(Item {
                id: r.get(0)?,
                title: r.get(1)?,
                body: r.get(2)?,
            }),
            None => None,
        })
    }

    pub fn create(&self, title: &str, body: &str) -> Result<Item, CreateError> {
        let (title, body) = (title.trim(), body.trim());
        if title.is_empty() {
            return Err(CreateError::EmptyTitle);
        }
        let conn = self.pool.write_conn();
        conn.execute(
            "INSERT INTO items (title, body) VALUES (?1, ?2)",
            [title, body],
        )
        .map_err(|e| CreateError::Storage(e.into()))?;
        Ok(Item {
            id: conn.last_insert_rowid(),
            title: title.into(),
            body: body.into(),
        })
    }

    pub fn delete(&self, id: i64) -> Result<bool> {
        Ok(self
            .pool
            .write_conn()
            .execute("DELETE FROM items WHERE id = ?1", [id])?
            > 0)
    }
}
