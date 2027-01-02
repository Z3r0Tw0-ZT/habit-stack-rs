//! Rows behind the journal. The contents of a row are opaque here: turning
//! them into entries, and encrypting them, belongs to `crate::journal`.

use super::{bad_column, Storage};
use crate::crypto::Lock;
use chrono::NaiveDate;
use rusqlite::{params, OptionalExtension};
use uuid::Uuid;

impl Storage {
    pub fn journal_rows(&self) -> anyhow::Result<Vec<(NaiveDate, Vec<u8>)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT date, payload FROM journal_entries ORDER BY date")?;
        let rows = stmt.query_map([], |row| {
            let date: String = row.get(0)?;
            let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
                .map_err(|e| bad_column(0, e))?;
            Ok((date, row.get(1)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn put_journal_row(&self, date: NaiveDate, payload: &[u8]) -> anyhow::Result<()> {
        // An upsert rather than a replace, which would drop the day's photos.
        self.conn.execute(
            r#"INSERT INTO journal_entries (date, payload) VALUES (?1, ?2)
               ON CONFLICT(date) DO UPDATE SET payload = excluded.payload"#,
            params![date.to_string(), payload],
        )?;
        Ok(())
    }

    /// Photos of that day go with it through the cascade.
    pub fn delete_journal_row(&self, date: NaiveDate) -> anyhow::Result<()> {
        self.conn.execute(
            "DELETE FROM journal_entries WHERE date = ?1",
            params![date.to_string()],
        )?;
        Ok(())
    }

    /// Works on a locked journal too, where only the days are readable.
    pub fn has_journal_row(&self, date: NaiveDate) -> anyhow::Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM journal_entries WHERE date = ?1)",
            params![date.to_string()],
            |row| row.get(0),
        )?)
    }

    /// Which photos there are and the day each belongs to, in the order shown.
    pub fn photo_ids(&self) -> anyhow::Result<Vec<(Uuid, NaiveDate)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, date FROM journal_photos ORDER BY date, position")?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let date: String = row.get(1)?;
            Ok((
                Uuid::parse_str(&id).map_err(|e| bad_column(0, e))?,
                NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|e| bad_column(1, e))?,
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn photo(&self, id: Uuid) -> anyhow::Result<Vec<u8>> {
        Ok(self.conn.query_row(
            "SELECT payload FROM journal_photos WHERE id = ?1",
            params![id.to_string()],
            |row| row.get(0),
        )?)
    }

    /// Adds a photo after the others of that day, which must have an entry.
    pub fn add_photo(&self, id: Uuid, date: NaiveDate, payload: &[u8]) -> anyhow::Result<()> {
        self.conn.execute(
            r#"INSERT INTO journal_photos (id, date, position, payload)
               VALUES (?1, ?2,
                       (SELECT COALESCE(MAX(position) + 1, 0)
                        FROM journal_photos WHERE date = ?2),
                       ?3)"#,
            params![id.to_string(), date.to_string(), payload],
        )?;
        Ok(())
    }

    /// Replaces the contents of a photo, leaving it where it is.
    pub fn set_photo(&self, id: Uuid, payload: &[u8]) -> anyhow::Result<()> {
        self.conn.execute(
            "UPDATE journal_photos SET payload = ?2 WHERE id = ?1",
            params![id.to_string(), payload],
        )?;
        Ok(())
    }

    pub fn delete_photo(&self, id: Uuid) -> anyhow::Result<()> {
        self.conn.execute(
            "DELETE FROM journal_photos WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }

    /// Present while the journal has a passcode. The rows are encrypted then.
    pub fn journal_lock(&self) -> anyhow::Result<Option<Lock>> {
        Ok(self
            .conn
            .query_row(
                "SELECT salt, work_factor, sealed_key FROM journal_lock",
                [],
                |row| {
                    Ok(Lock {
                        salt: row.get(0)?,
                        work_factor: row.get(1)?,
                        sealed_key: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn set_journal_lock(&self, lock: &Lock) -> anyhow::Result<()> {
        self.conn.execute(
            r#"INSERT OR REPLACE INTO journal_lock (id, salt, work_factor, sealed_key)
               VALUES (1, ?1, ?2, ?3)"#,
            params![lock.salt, lock.work_factor, lock.sealed_key],
        )?;
        Ok(())
    }

    /// Fingerprint unlock makes no sense without a passcode, so it goes too.
    pub fn clear_journal_lock(&self) -> anyhow::Result<()> {
        self.conn
            .execute_batch("DELETE FROM journal_lock; DELETE FROM journal_biometric;")?;
        Ok(())
    }

    /// The journal's key as sealed by the phone, which hands it back only for a
    /// fingerprint. Present while fingerprint unlock is on.
    pub fn journal_fingerprint(&self) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT sealed_key FROM journal_biometric", [], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn set_journal_fingerprint(&self, sealed_key: Option<&[u8]>) -> anyhow::Result<()> {
        match sealed_key {
            Some(key) => self.conn.execute(
                "INSERT OR REPLACE INTO journal_biometric (id, sealed_key) VALUES (1, ?1)",
                params![key],
            )?,
            None => self.conn.execute("DELETE FROM journal_biometric", [])?,
        };
        Ok(())
    }

    /// Erases every entry and photo along with the passcode.
    pub fn clear_journal(&self) -> anyhow::Result<()> {
        self.in_transaction(|| {
            self.conn.execute("DELETE FROM journal_entries", [])?;
            self.clear_journal_lock()
        })
    }
}
