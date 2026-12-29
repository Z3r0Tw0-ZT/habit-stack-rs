use chrono::{NaiveDate, NaiveDateTime};
use habit_stack_rs::backup;
use habit_stack_rs::model::{Habit, HabitStatus, Reminder};
use habit_stack_rs::storage::Storage;
use habit_stack_rs::view_model::AppState;
use serde_json::Value;
use tempfile::{tempdir, NamedTempFile};

fn at(hour: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2026, 3, 4)
        .unwrap()
        .and_hms_opt(hour, 5, 6)
        .unwrap()
}

#[test]
fn backup_holds_habits_entries_reminders_and_settings() {
    let db = NamedTempFile::new().unwrap();
    let storage = Storage::new(db.path()).unwrap();

    let read = Habit::new("Read \"books\"", Some("#34D399".into())).with_emoji(Some("📚".into()));
    storage.create_habit(&read).unwrap();
    let mut old = Habit::new("Old", None);
    old.archived = true;
    storage.create_habit(&old).unwrap();

    // Far outside the range the graph loads.
    for (year, status) in [(2001, HabitStatus::Done), (2026, HabitStatus::Skipped)] {
        let date = NaiveDate::from_ymd_opt(year, 1, 2).unwrap();
        storage.upsert_entry(read.id, date, status, None).unwrap();
        // Notes are only stored when an existing entry is updated.
        storage
            .upsert_entry(read.id, date, status, Some("note".into()))
            .unwrap();
    }
    storage.upsert_reminder(&Reminder::new(read.id)).unwrap();
    storage.set_setting("graph_weeks", "26").unwrap();

    let json: Value = serde_json::from_str(&backup::to_json(&storage, at(9)).unwrap()).unwrap();

    assert_eq!(json["format_version"], 1);
    assert_eq!(json["settings"]["graph_weeks"], "26");
    let habits = json["habits"].as_array().unwrap();
    assert_eq!(habits.len(), 2);

    let saved = habits.iter().find(|h| h["id"] == read.id.to_string()).unwrap();
    assert_eq!(saved["name"], "Read \"books\"");
    assert_eq!(saved["emoji"], "📚");
    assert_eq!(saved["reminder"]["time"], "09:00");
    let entries = saved["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let oldest = entries.iter().find(|e| e["date"] == "2001-01-02").unwrap();
    assert_eq!(oldest["status"], "done");
    assert_eq!(oldest["note"], "note");

    let archived = habits.iter().find(|h| h["id"] == old.id.to_string()).unwrap();
    assert_eq!(archived["archived"], true);
    assert!(archived["reminder"].is_null());
}

#[test]
fn a_new_backup_keeps_the_older_file() {
    let db = NamedTempFile::new().unwrap();
    let storage = Storage::new(db.path()).unwrap();
    let dir = tempdir().unwrap();

    let first = backup::save_to(&storage, dir.path(), at(9)).unwrap();
    let second = backup::save_to(&storage, dir.path(), at(10)).unwrap();

    assert_eq!(
        first.file_name().unwrap(),
        "habit-stack-backup-2026-03-04-090506.json"
    );
    assert!(first.exists() && second.exists());
}

/// One habit with an entry, a reminder and a setting.
fn sample_backup() -> String {
    let db = NamedTempFile::new().unwrap();
    let storage = Storage::new(db.path()).unwrap();
    let habit = Habit::new("Read", None).with_emoji(Some("📚".into()));
    storage.create_habit(&habit).unwrap();
    let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
    for note in [None, Some("note".to_string())] {
        storage
            .upsert_entry(habit.id, date, HabitStatus::Done, note)
            .unwrap();
    }
    storage.upsert_reminder(&Reminder::new(habit.id)).unwrap();
    storage.set_setting("graph_weeks", "26").unwrap();
    backup::to_json(&storage, at(9)).unwrap()
}

#[test]
fn restoring_replaces_everything_and_loses_nothing() {
    let db = NamedTempFile::new().unwrap();
    // A fresh app holds its default habit, which the restore must remove.
    let mut state = AppState::new(Storage::new(db.path()).unwrap()).unwrap();
    state.storage.set_setting("theme_mode", "light").unwrap();

    let text = sample_backup();
    state.restore(&backup::parse(&text).unwrap()).unwrap();

    assert_eq!(state.habits.len(), 1);
    assert_eq!(state.habits[0].name, "Read");
    assert_eq!(state.graph_weeks, 26);
    assert_eq!(state.reminders.len(), 1);
    // Backing up again gives the very same file.
    assert_eq!(backup::to_json(&state.storage, at(9)).unwrap(), text);
}

#[test]
fn bad_files_are_rejected() {
    let good = sample_backup();
    assert!(backup::parse(&good).is_ok());
    for (from, to) in [
        ("\"done\"", "\"finished\""),
        ("2026-01-02", "2026-13-02"),
        ("\"09:00\"", "\"25:00\""),
        ("\"days\": 127", "\"days\": 0"),
        ("\"format_version\": 1", "\"format_version\": 2"),
        ("\"26\"", "26"),
    ] {
        assert!(good.contains(from), "{from} is not in the sample");
        assert!(backup::parse(&good.replace(from, to)).is_err(), "{to} was accepted");
    }
    for text in ["", "hello", "{}", "[]", &good[..good.len() / 2]] {
        assert!(backup::parse(text).is_err());
    }
}

#[test]
fn a_failed_restore_keeps_the_current_data() {
    let db = NamedTempFile::new().unwrap();
    let storage = Storage::new(db.path()).unwrap();
    storage.create_habit(&Habit::new("Mine", None)).unwrap();
    storage.set_setting("theme_mode", "light").unwrap();

    // The same habit twice breaks the primary key part-way through.
    let mut broken = backup::parse(&sample_backup()).unwrap();
    broken.habits.push(broken.habits[0].clone());
    assert!(storage.replace_all(&broken).is_err());

    let habits = storage.list_habits(true).unwrap();
    assert_eq!(habits.len(), 1);
    assert_eq!(habits[0].name, "Mine");
    assert_eq!(storage.list_settings().unwrap().len(), 1);
}
