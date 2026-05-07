use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::time::Duration;

use crate::model::{CapturedItem, HistoryItem, MAX_HISTORY_ITEMS, StoredItem};

const SLOT_MIN: u8 = 1;
const SLOT_MAX: u8 = 9;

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
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                created_at INTEGER NOT NULL,
                kind TEXT NOT NULL,
                target TEXT NOT NULL,
                preview TEXT NOT NULL,
                digest TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                source_app TEXT NOT NULL DEFAULT '',
                source_title TEXT NOT NULL DEFAULT '',
                snippet_trigger TEXT NOT NULL DEFAULT '',
                data BLOB NOT NULL
            );
            CREATE TABLE IF NOT EXISTS slots (
                slot INTEGER PRIMARY KEY,
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE
            );
            CREATE INDEX IF NOT EXISTS idx_items_created_at ON items(created_at DESC, id DESC);
            ",
        )?;

        ensure_items_column(&conn, "pinned", "INTEGER NOT NULL DEFAULT 0")?;
        ensure_items_column(&conn, "source_app", "TEXT NOT NULL DEFAULT ''")?;
        ensure_items_column(&conn, "source_title", "TEXT NOT NULL DEFAULT ''")?;
        ensure_items_column(&conn, "snippet_trigger", "TEXT NOT NULL DEFAULT ''")?;
        conn.execute_batch(
            "
            CREATE INDEX IF NOT EXISTS idx_items_pinned ON items(pinned DESC, created_at DESC, id DESC);
            CREATE INDEX IF NOT EXISTS idx_items_snippet_trigger ON items(snippet_trigger);
            CREATE UNIQUE INDEX IF NOT EXISTS idx_slots_item_id ON slots(item_id);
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
            INSERT INTO items (
                created_at,
                kind,
                target,
                preview,
                digest,
                size_bytes,
                pinned,
                source_app,
                source_title,
                snippet_trigger,
                data
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, '', ?9)
            ",
            params![
                item.created_at,
                item.kind,
                item.target,
                item.preview,
                item.digest,
                item.size_bytes as i64,
                item.source_app,
                item.source_title,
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
            SELECT
                items.id,
                items.created_at,
                items.kind,
                items.target,
                items.preview,
                items.size_bytes,
                items.pinned,
                items.source_app,
                items.source_title,
                items.snippet_trigger,
                slots.slot
            FROM items
            LEFT JOIN slots ON slots.item_id = items.id
            ORDER BY items.pinned DESC, items.id DESC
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
                pinned: row.get::<_, i64>(6)? != 0,
                source_app: row.get(7)?,
                source_title: row.get(8)?,
                snippet_trigger: row.get(9)?,
                slot: row.get::<_, Option<i64>>(10)?.map(|value| value as u8),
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

    pub fn get_slot_item_id(&self, slot: u8) -> Result<Option<i64>> {
        validate_slot(slot)?;
        self.conn
            .query_row(
                "SELECT item_id FROM slots WHERE slot = ?1",
                [slot as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn assign_slot(&self, slot: u8, item_id: i64) -> Result<()> {
        validate_slot(slot)?;
        self.conn.execute(
            "DELETE FROM slots WHERE slot = ?1 OR item_id = ?2",
            params![slot as i64, item_id],
        )?;
        self.conn.execute(
            "
            INSERT INTO slots (slot, item_id)
            VALUES (?1, ?2)
            ON CONFLICT(slot) DO UPDATE SET item_id = excluded.item_id
            ",
            params![slot as i64, item_id],
        )?;
        Ok(())
    }

    pub fn toggle_pin(&self, item_id: i64) -> Result<bool> {
        let next = !self.is_pinned(item_id)?;
        self.set_pin(item_id, next)?;
        Ok(next)
    }

    pub fn set_pin(&self, item_id: i64, pinned: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE items SET pinned = ?2 WHERE id = ?1",
            params![item_id, if pinned { 1 } else { 0 }],
        )?;
        Ok(())
    }

    pub fn is_pinned(&self, item_id: i64) -> Result<bool> {
        self.conn
            .query_row("SELECT pinned FROM items WHERE id = ?1", [item_id], |row| {
                row.get::<_, i64>(0)
            })
            .optional()?
            .map(|value| value != 0)
            .ok_or_else(|| rusqlite::Error::QueryReturnedNoRows.into())
    }

    pub fn set_snippet_trigger(&self, item_id: i64, trigger: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE items SET snippet_trigger = ?2 WHERE id = ?1",
            params![item_id, trigger],
        )?;
        Ok(())
    }

    pub fn clear_snippet_trigger(&self, item_id: i64) -> Result<()> {
        self.set_snippet_trigger(item_id, "")
    }

    pub fn find_snippet_item_id(&self, trigger: &str) -> Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT id FROM items WHERE snippet_trigger = ?1 ORDER BY pinned DESC, id DESC LIMIT 1",
                [trigger],
                |row| row.get(0),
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
        self.conn.execute(
            "DELETE FROM slots WHERE item_id NOT IN (SELECT id FROM items)",
            [],
        )?;
        Ok(())
    }
}

fn ensure_items_column(conn: &Connection, column: &str, definition: &str) -> Result<()> {
    let exists = conn
        .prepare("PRAGMA table_info(items)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .flatten()
        .any(|name| name == column);

    if !exists {
        conn.execute(
            &format!("ALTER TABLE items ADD COLUMN {column} {definition}"),
            [],
        )?;
    }

    Ok(())
}

fn validate_slot(slot: u8) -> Result<()> {
    if !(SLOT_MIN..=SLOT_MAX).contains(&slot) {
        anyhow::bail!("slot must be between {SLOT_MIN} and {SLOT_MAX}");
    }
    Ok(())
}
