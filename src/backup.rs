//! Writes everything the app stores to a single JSON file the user can keep,
//! and reads such a file back.

use crate::model::{Habit, HabitEntry, HabitStatus, Reminder, ScheduleKind};
use crate::storage::Storage;
use anyhow::{anyhow, bail, Context};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Raise this when the layout of the file changes, so a reader can tell which
/// layout it was given.
const FORMAT_VERSION: u64 = 1;

/// Far above any real backup; stops a wrongly picked video filling memory.
#[cfg(not(target_os = "android"))]
const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// A backup file that has been read and fully checked.
#[derive(Debug, Clone)]
pub struct Backup {
    pub created_at: NaiveDateTime,
    pub habits: Vec<Habit>,
    pub entries: Vec<HabitEntry>,
    pub reminders: Vec<Reminder>,
    pub settings: Vec<(String, String)>,
}

/// Every habit (archived ones too) with its check-ins and reminder, plus the
/// app settings.
pub fn to_json(storage: &Storage, now: NaiveDateTime) -> anyhow::Result<String> {
    // Dates are compared as text in SQL, so stay within four-digit years.
    let first = NaiveDate::from_ymd_opt(0, 1, 1).unwrap_or_default();
    let last = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap_or_default();
    let reminders = storage.list_reminders()?;

    let mut habits = Vec::new();
    for habit in storage.list_habits(true)? {
        let entries: Vec<Value> = storage
            .entries_for_period(&[habit.id], first, last)?
            .iter()
            .map(|e| {
                json!({
                    "id": e.id.to_string(),
                    "date": e.date.to_string(),
                    "status": e.status.as_str(),
                    "note": e.note,
                })
            })
            .collect();
        let reminder = reminders.iter().find(|r| r.habit_id == habit.id).map(|r| {
            json!({
                "time": r.time_string(),
                "days": r.days,
                "kind": r.kind.as_str(),
                "interval_days": r.interval_days,
                "day_of_month": r.day_of_month,
                "start_date": r.start_date.to_string(),
                "enabled": r.enabled,
                "last_fired": r.last_fired.map(|d| d.to_string()),
            })
        });
        habits.push(json!({
            "id": habit.id.to_string(),
            "name": habit.name,
            "color": habit.color,
            "emoji": habit.emoji,
            "created_at": habit.created_at.to_string(),
            "archived": habit.archived,
            "entries": entries,
            "reminder": reminder,
        }));
    }

    let settings: serde_json::Map<String, Value> = storage
        .list_settings()?
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect();

    Ok(serde_json::to_string_pretty(&json!({
        "format_version": FORMAT_VERSION,
        "created_at": now.format("%Y-%m-%dT%H:%M:%S").to_string(),
        "habits": habits,
        "settings": settings,
    }))?)
}

/// The time is part of the name so a new backup never replaces an older one.
pub fn file_name(now: NaiveDateTime) -> String {
    format!("habit-stack-backup-{}.json", now.format("%Y-%m-%d-%H%M%S"))
}

/// Writes a backup into `dir` and returns the file's path.
pub fn save_to(storage: &Storage, dir: &Path, now: NaiveDateTime) -> anyhow::Result<PathBuf> {
    let json = to_json(storage, now)?;
    std::fs::create_dir_all(dir)?;
    let path = dir.join(file_name(now));
    std::fs::write(&path, json)?;
    Ok(path)
}

/// The user's Downloads folder, or their home folder when there is none.
#[cfg(not(target_os = "android"))]
pub fn default_dir() -> anyhow::Result<PathBuf> {
    let dirs = directories::UserDirs::new()
        .ok_or_else(|| anyhow::anyhow!("Could not find the home folder"))?;
    Ok(dirs
        .download_dir()
        .unwrap_or_else(|| dirs.home_dir())
        .to_path_buf())
}

/// Reads the text of a file the user picked.
#[cfg(not(target_os = "android"))]
pub fn read_file(path: &Path) -> anyhow::Result<String> {
    if std::fs::metadata(path)?.len() > MAX_FILE_BYTES {
        bail!("the file is too large to be a backup");
    }
    std::fs::read_to_string(path).context("could not read the file")
}

/// Checks every value before anything is stored. A bad row in the database
/// would stop the app from starting, so one bad value rejects the whole file.
pub fn parse(text: &str) -> anyhow::Result<Backup> {
    let root: Value =
        serde_json::from_str(text).map_err(|_| anyhow!("this is not a Habit Stack backup"))?;
    let version = root["format_version"]
        .as_u64()
        .ok_or_else(|| anyhow!("this is not a Habit Stack backup"))?;
    if version > FORMAT_VERSION {
        bail!("this backup was made by a newer version of the app");
    }

    let mut backup = Backup {
        created_at: NaiveDateTime::parse_from_str(text_of(&root, "created_at")?, "%Y-%m-%dT%H:%M:%S")
            .context("bad created_at")?,
        habits: Vec::new(),
        entries: Vec::new(),
        reminders: Vec::new(),
        settings: Vec::new(),
    };

    for item in list_of(&root, "habits")? {
        let habit = Habit {
            id: id_of(item)?,
            name: text_of(item, "name")?.to_string(),
            color: optional_text(item, "color")?,
            emoji: optional_text(item, "emoji")?,
            created_at: date_of(item, "created_at")?,
            archived: bool_of(item, "archived")?,
        };
        for entry in list_of(item, "entries")? {
            backup.entries.push(HabitEntry {
                id: id_of(entry)?,
                habit_id: habit.id,
                date: date_of(entry, "date")?,
                status: HabitStatus::from_str(text_of(entry, "status")?)
                    .ok_or_else(|| anyhow!("bad status"))?,
                note: optional_text(entry, "note")?,
            });
        }
        if !item["reminder"].is_null() {
            backup
                .reminders
                .push(parse_reminder(habit.id, &item["reminder"])?);
        }
        backup.habits.push(habit);
    }

    let settings = root["settings"]
        .as_object()
        .ok_or_else(|| anyhow!("bad settings"))?;
    for (key, value) in settings {
        let value = value.as_str().ok_or_else(|| anyhow!("bad settings"))?;
        backup.settings.push((key.clone(), value.to_string()));
    }
    Ok(backup)
}

fn parse_reminder(habit_id: Uuid, item: &Value) -> anyhow::Result<Reminder> {
    let (hour, minute) =
        Reminder::parse_time(text_of(item, "time")?).ok_or_else(|| anyhow!("bad time"))?;
    Ok(Reminder {
        habit_id,
        hour,
        minute,
        days: number_of(item, "days", 1, 127)? as u8,
        kind: ScheduleKind::parse(text_of(item, "kind")?).ok_or_else(|| anyhow!("bad kind"))?,
        interval_days: number_of(item, "interval_days", 1, 365)?,
        day_of_month: number_of(item, "day_of_month", 1, 31)?,
        start_date: date_of(item, "start_date")?,
        enabled: bool_of(item, "enabled")?,
        last_fired: if item["last_fired"].is_null() {
            None
        } else {
            Some(date_of(item, "last_fired")?)
        },
    })
}

// Small readers that name the bad field when a value is missing or wrong.

fn text_of<'a>(item: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    item[key].as_str().ok_or_else(|| anyhow!("bad {key}"))
}

fn optional_text(item: &Value, key: &str) -> anyhow::Result<Option<String>> {
    if item[key].is_null() {
        return Ok(None);
    }
    Ok(Some(text_of(item, key)?.to_string()))
}

fn list_of<'a>(item: &'a Value, key: &str) -> anyhow::Result<&'a Vec<Value>> {
    item[key].as_array().ok_or_else(|| anyhow!("bad {key}"))
}

fn bool_of(item: &Value, key: &str) -> anyhow::Result<bool> {
    item[key].as_bool().ok_or_else(|| anyhow!("bad {key}"))
}

fn number_of(item: &Value, key: &str, min: u64, max: u64) -> anyhow::Result<u32> {
    item[key]
        .as_u64()
        .filter(|n| (min..=max).contains(n))
        .map(|n| n as u32)
        .ok_or_else(|| anyhow!("bad {key}"))
}

fn id_of(item: &Value) -> anyhow::Result<Uuid> {
    Uuid::parse_str(text_of(item, "id")?).map_err(|_| anyhow!("bad id"))
}

fn date_of(item: &Value, key: &str) -> anyhow::Result<NaiveDate> {
    NaiveDate::parse_from_str(text_of(item, key)?, "%Y-%m-%d")
        .ok()
        // Dates are compared as text in SQL, which needs four-digit years.
        .filter(|date| (0..=9999).contains(&date.year()))
        .ok_or_else(|| anyhow!("bad {key}"))
}
