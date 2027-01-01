//! Rows behind the pet. What earns XP, and how much, belongs to `crate::pet`.

use super::{bad_column, Storage};
use crate::pet::{Event, EventKind, Identity, Trip};
use chrono::{NaiveDate, NaiveDateTime};
use rusqlite::{params, OptionalExtension, Params};

/// How `started_at` is written, here and in backups.
pub const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%S";

impl Storage {
    pub fn pet(&self) -> anyhow::Result<Option<Identity>> {
        Ok(self
            .conn
            .query_row(
                "SELECT name, color_index, adopted_on FROM pet",
                [],
                |row| {
                    let adopted_on: String = row.get(2)?;
                    Ok(Identity {
                        name: row.get(0)?,
                        color_index: row.get(1)?,
                        adopted_on: NaiveDate::parse_from_str(&adopted_on, "%Y-%m-%d")
                            .map_err(|e| bad_column(2, e))?,
                    })
                },
            )
            .optional()?)
    }

    pub fn set_pet(&self, pet: &Identity) -> anyhow::Result<()> {
        self.conn.execute(
            r#"INSERT OR REPLACE INTO pet (id, name, color_index, adopted_on)
               VALUES (1, ?1, ?2, ?3)"#,
            params![pet.name, pet.color_index, pet.adopted_on.to_string()],
        )?;
        Ok(())
    }

    /// Oldest first.
    pub fn pet_events(&self) -> anyhow::Result<Vec<Event>> {
        self.select_pet_events("ORDER BY date, kind, ref", [])
    }

    pub fn pet_events_on(&self, date: NaiveDate) -> anyhow::Result<Vec<Event>> {
        self.select_pet_events("WHERE date = ?1", params![date.to_string()])
    }

    /// Oldest first.
    pub fn pet_trips(&self) -> anyhow::Result<Vec<Trip>> {
        let events = self.select_pet_events(
            "WHERE kind = ?1 ORDER BY date",
            params![EventKind::Trip.as_str()],
        )?;
        Ok(events.iter().filter_map(Trip::from_event).collect())
    }

    fn select_pet_events(&self, rest: &str, params: impl Params) -> anyhow::Result<Vec<Event>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT date, kind, ref, xp, started_at FROM pet_events {rest}"
        ))?;
        let rows = stmt.query_map(params, |row| {
            let date: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let started_at: Option<String> = row.get(4)?;
            Ok(Event {
                date: NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|e| bad_column(0, e))?,
                kind: EventKind::parse(&kind).ok_or_else(|| bad_column(1, "invalid kind"))?,
                reference: row.get(2)?,
                xp: row.get(3)?,
                started_at: started_at
                    .map(|at| NaiveDateTime::parse_from_str(&at, TIME_FORMAT))
                    .transpose()
                    .map_err(|e| bad_column(4, e))?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The sum of everything but trips.
    pub fn pet_care_xp(&self) -> anyhow::Result<u32> {
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(xp), 0) FROM pet_events WHERE kind <> ?1",
            params![EventKind::Trip.as_str()],
            |row| row.get(0),
        )?)
    }

    pub fn add_pet_event(&self, event: &Event) -> anyhow::Result<()> {
        self.conn.execute(
            r#"INSERT INTO pet_events (date, kind, ref, xp, started_at)
               VALUES (?1, ?2, ?3, ?4, ?5)"#,
            params![
                event.date.to_string(),
                event.kind.as_str(),
                event.reference,
                event.xp,
                event.started_at.map(|at| at.format(TIME_FORMAT).to_string()),
            ],
        )?;
        Ok(())
    }

    pub fn delete_pet_event(
        &self,
        date: NaiveDate,
        kind: EventKind,
        reference: &str,
    ) -> anyhow::Result<()> {
        self.conn.execute(
            "DELETE FROM pet_events WHERE date = ?1 AND kind = ?2 AND ref = ?3",
            params![date.to_string(), kind.as_str(), reference],
        )?;
        Ok(())
    }

    pub(super) fn clear_pet(&self) -> anyhow::Result<()> {
        self.conn
            .execute_batch("DELETE FROM pet_events; DELETE FROM pet;")?;
        Ok(())
    }
}
