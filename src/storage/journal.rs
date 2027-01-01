//! Rows behind the journal. The contents of a row are opaque here: turning
//! them into entries, and encrypting them, belongs to `crate::journal`.

use super::{bad_column, Storage};
use chrono::NaiveDate;
use rusqlite::params;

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

    pub(super) fn clear_journal(&self) -> anyhow::Result<()> {
        self.conn.execute("DELETE FROM journal_entries", [])?;
        Ok(())
    }
}
