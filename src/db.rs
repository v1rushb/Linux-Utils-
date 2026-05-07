use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::Duration;

use crate::model::{CapturedItem, HistoryItem, MAX_HISTORY_ITEMS, StoredItem};

pub struct HistoryDb {
    conn: Connection,
}

impl HistoryDb {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open database at {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(2))?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at INTEGER NOT NULL,
                kind TEXT NOT NULL,
                target TEXT NOT NULL,
                preview TEXT NOT NULL,
                digest TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                data BLOB NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_items_created_at ON items(created_at DESC, id DESC);
            ",
        )?;

        Ok(Self { conn })
    }

    pub fn insert_capture(&self, item: &CapturedItem) -> Result<bool> {
        let latest_digest = self
            .conn
            .query_row(
                "SELECT digest FROM items ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?;

        if latest_digest.as_deref() == Some(item.digest.as_str()) {
            return Ok(false);
        }

        self.conn.execute(
            "
            INSERT INTO items (created_at, kind, target, preview, digest, size_bytes, data)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ",
            params![
                item.created_at,
                item.kind,
                item.target,
                item.preview,
                item.digest,
                item.size_bytes as i64,
                item.data,
            ],
        )?;

        self.trim_history(MAX_HISTORY_ITEMS)?;
        Ok(true)
    }

    pub fn list_items(&self, limit: usize) -> Result<Vec<HistoryItem>> {
        let limit = limit.clamp(1, MAX_HISTORY_ITEMS);
        let mut statement = self.conn.prepare(
            "
            SELECT id, created_at, kind, target, preview, size_bytes
            FROM items
            ORDER BY id DESC
            LIMIT ?1
            ",
        )?;

        let rows = statement.query_map([limit as i64], |row| {
            Ok(HistoryItem {
                id: row.get(0)?,
                created_at: row.get(1)?,
                kind: row.get(2)?,
                target: row.get(3)?,
                preview: row.get(4)?,
                size_bytes: row.get::<_, i64>(5)? as usize,
            })
        })?;

        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }

        Ok(items)
    }

    pub fn get_item(&self, id: i64) -> Result<Option<StoredItem>> {
        self.conn
            .query_row(
                "SELECT target, data FROM items WHERE id = ?1",
                [id],
                |row| {
                    Ok(StoredItem {
                        target: row.get(0)?,
                        data: row.get(1)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    fn trim_history(&self, keep: usize) -> Result<()> {
        self.conn.execute(
            "
            DELETE FROM items
            WHERE id NOT IN (
                SELECT id FROM items ORDER BY id DESC LIMIT ?1
            )
            ",
            [keep as i64],
        )?;
        Ok(())
    }
}
