use age::secrecy::SecretString;
use chrono::{NaiveDate, NaiveDateTime};
use habit_stack_rs::backup;
use habit_stack_rs::model::{Habit, HabitStatus, Reminder};
use habit_stack_rs::pet::Pet;
use habit_stack_rs::storage::Storage;
use habit_stack_rs::view_model::AppState;
use serde_json::Value;
use std::path::{Path, PathBuf};
use tempfile::{tempdir, NamedTempFile, TempDir};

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

    assert_eq!(json["format_version"], 2);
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

fn password(text: &str) -> SecretString {
    SecretString::from(text.to_string())
}

/// One habit with an entry, a reminder and a setting.
fn sample_storage() -> (Storage, NamedTempFile) {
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
    // Opening the app adds a pet to any storage without one.
    Pet::load(&storage, date).unwrap();
    (storage, db)
}

fn sample_json() -> String {
    backup::to_json(&sample_storage().0, at(9)).unwrap()
}

/// The sample as an encrypted file whose password is "correct horse".
fn sample_file() -> (PathBuf, TempDir) {
    let dir = tempdir().unwrap();
    let path = dir.path().join(backup::file_name(at(9)));
    let (storage, _db) = sample_storage();
    backup::write_encrypted(&storage, &path, password("correct horse"), at(9)).unwrap();
    (path, dir)
}

/// An app with data of its own, to see whether a restore touched it.
fn app_with_own_habit() -> (Storage, NamedTempFile) {
    let db = NamedTempFile::new().unwrap();
    let storage = Storage::new(db.path()).unwrap();
    storage.create_habit(&Habit::new("Mine", None)).unwrap();
    storage.set_setting("theme_mode", "light").unwrap();
    (storage, db)
}

fn assert_untouched(storage: &Storage) {
    let habits = storage.list_habits(true).unwrap();
    assert_eq!(habits.len(), 1);
    assert_eq!(habits[0].name, "Mine");
    assert_eq!(storage.list_settings().unwrap().len(), 1);
}

#[test]
fn backup_names_hold_the_time_so_none_replaces_another() {
    assert_eq!(
        backup::file_name(at(9)),
        "habit-stack-backup-2026-03-04-090506.tar.age"
    );
    assert_ne!(backup::file_name(at(9)), backup::file_name(at(10)));
}

#[test]
fn passwords_must_be_long_enough_and_typed_the_same_twice() {
    assert!(backup::check_password("1234567", "1234567").is_err());
    assert!(backup::check_password("12345678", "12345679").is_err());
    assert!(backup::check_password("12345678", "12345678").is_ok());
    // Characters, not bytes.
    assert!(backup::check_password("pässwö", "pässwö").is_err());
}

#[test]
fn restoring_replaces_everything_and_loses_nothing() {
    let db = NamedTempFile::new().unwrap();
    // A fresh app holds its default habit, which the restore must remove.
    let mut state = AppState::new(Storage::new(db.path()).unwrap()).unwrap();
    state.storage.set_setting("theme_mode", "light").unwrap();

    let (path, _dir) = sample_file();
    assert!(backup::is_encrypted(&path).unwrap());
    let summary = backup::read(&path, &password("correct horse")).unwrap();
    assert_eq!((summary.habits.len(), summary.entries.len()), (1, 1));
    assert_eq!(summary.created_at, at(9));

    backup::restore(&state.storage, &path, &password("correct horse")).unwrap();
    state.reload().unwrap();

    assert_eq!(state.habits.len(), 1);
    assert_eq!(state.habits[0].name, "Read");
    assert_eq!(state.graph_weeks, 26);
    assert_eq!(state.reminders.len(), 1);
    // Backing up again gives the very same contents.
    let again = backup::parse(&backup::to_json(&state.storage, at(9)).unwrap()).unwrap();
    assert_eq!(format!("{again:?}"), format!("{summary:?}"));
}

#[test]
fn an_encrypted_backup_gives_nothing_away() {
    let (path, dir) = sample_file();
    let bytes = std::fs::read(&path).unwrap();
    for secret in ["Read", "habits", "data.json", "graph_weeks", "correct horse"] {
        assert!(
            !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
            "{secret} is readable"
        );
    }
    // And no half-written file is left next to it.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_wrong_password_is_named_and_changes_nothing() {
    let (path, _dir) = sample_file();
    let (storage, _db) = app_with_own_habit();
    for wrong in ["", "correct horsf"] {
        let error = backup::read(&path, &password(wrong)).unwrap_err();
        assert_eq!(error.to_string(), "wrong password");
        assert!(backup::restore(&storage, &path, &password(wrong)).is_err());
    }
    assert_untouched(&storage);
}

#[test]
fn a_damaged_or_cut_off_backup_changes_nothing() {
    let (path, _dir) = sample_file();
    let good = std::fs::read(&path).unwrap();
    let (storage, _db) = app_with_own_habit();

    let mut flipped = good.clone();
    *flipped.last_mut().unwrap() ^= 1;
    for bad in [flipped, good[..good.len() - 1].to_vec(), good[..good.len() / 2].to_vec()] {
        std::fs::write(&path, bad).unwrap();
        assert!(backup::restore(&storage, &path, &password("correct horse")).is_err());
    }
    assert_untouched(&storage);
}

/// Large backups are encrypted in 64 KB pieces, and the last one only proves
/// itself once everything has been read.
#[test]
fn a_backup_missing_only_its_end_changes_nothing() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big");
    let (big, _big_db) = sample_storage();
    big.create_habit(&Habit::new("x".repeat(200_000), None)).unwrap();
    backup::write_encrypted(&big, &path, password("correct horse"), at(9)).unwrap();

    let (storage, _db) = app_with_own_habit();
    let good = std::fs::read(&path).unwrap();
    for missing in [1, 500, 5_000] {
        std::fs::write(&path, &good[..good.len() - missing]).unwrap();
        assert!(
            backup::restore(&storage, &path, &password("correct horse")).is_err(),
            "{missing} bytes missing went unnoticed"
        );
    }
    assert_untouched(&storage);

    std::fs::write(&path, &good).unwrap();
    backup::restore(&storage, &path, &password("correct horse")).unwrap();
    assert_eq!(storage.list_habits(true).unwrap().len(), 2);
}

fn write_plain(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("old.json");
    std::fs::write(&path, text).unwrap();
    path
}

#[test]
fn old_unencrypted_backups_can_still_be_restored() {
    let dir = tempdir().unwrap();
    let old = sample_json().replace("\"format_version\": 2", "\"format_version\": 1");
    let path = write_plain(dir.path(), &old);
    assert!(!backup::is_encrypted(&path).unwrap());

    let (storage, _db) = app_with_own_habit();
    backup::restore(&storage, &path, &password("")).unwrap();
    assert_eq!(storage.list_habits(true).unwrap()[0].name, "Read");

    let path = write_plain(dir.path(), "a shopping list");
    assert!(backup::restore(&storage, &path, &password("")).is_err());
}

#[test]
fn bad_files_are_rejected() {
    let good = sample_json();
    assert!(backup::parse(&good).is_ok());
    for (from, to) in [
        ("\"done\"", "\"finished\""),
        ("2026-01-02", "2026-13-02"),
        ("\"09:00\"", "\"25:00\""),
        ("\"days\": 127", "\"days\": 0"),
        ("\"format_version\": 2", "\"format_version\": 3"),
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
    let (storage, _db) = app_with_own_habit();

    // The same habit twice breaks the primary key part-way through.
    let mut broken = backup::parse(&sample_json()).unwrap();
    broken.habits.push(broken.habits[0].clone());
    assert!(storage.replace_all(&broken).is_err());

    assert_untouched(&storage);
}
