use age::secrecy::SecretString;
use chrono::{Days, NaiveDate, NaiveDateTime};
use habit_stack_rs::backup;
use habit_stack_rs::crypto::JournalKey;
use habit_stack_rs::journal::{lock, Journal};
use habit_stack_rs::storage::Storage;
use std::path::Path;
use tempfile::{tempdir, NamedTempFile};

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, d).unwrap()
}

fn now() -> NaiveDateTime {
    day(20).and_hms_opt(9, 0, 0).unwrap()
}

fn storage() -> (Storage, NamedTempFile) {
    let db = NamedTempFile::new().unwrap();
    (Storage::new(db.path()).unwrap(), db)
}

fn secret(text: &str) -> SecretString {
    SecretString::from(text.to_string())
}

/// Two entries, the later one with a photo.
fn write_sample(storage: &Storage) {
    let mut journal = Journal::load(storage, day(20)).unwrap();
    journal.open(storage, day(19), day(20)).unwrap();
    journal.set_text("Saw the otter");
    journal.toggle_mood(5);
    journal.open(storage, day(20), day(20)).unwrap();
    journal.set_text("Rain again");
    journal.add_photo(storage, b"pretend this is a JPEG").unwrap();
}

fn open_with(storage: &Storage, key: &JournalKey) -> Journal {
    let mut journal = Journal::load(storage, day(20)).unwrap();
    assert!(journal.is_locked());
    journal.unlock(storage, key.clone()).unwrap();
    journal
}

fn assert_sample(storage: &Storage, journal: &Journal) {
    let texts: Vec<&str> = journal.entries().map(|e| e.text.as_str()).collect();
    assert_eq!(texts, ["Saw the otter", "Rain again"]);
    assert_eq!(journal.draft().text, "Rain again");
    let photo = journal.draft().photos[0];
    assert_eq!(journal.photo(storage, photo).unwrap(), b"pretend this is a JPEG");
}

fn holds(path: &Path, text: &[u8]) -> bool {
    std::fs::read(path).unwrap().windows(text.len()).any(|w| w == text)
}

#[test]
fn a_locked_journal_shows_nothing_until_it_is_opened() {
    let (storage, _db) = storage();
    write_sample(&storage);
    let key = lock::turn_on(&storage, &secret("walnut")).unwrap();

    let mut journal = Journal::load(&storage, day(20)).unwrap();
    assert!(journal.is_locked());
    assert_eq!(journal.entries().count(), 0);
    assert_eq!(journal.search("otter", 10).1, 0);
    assert!(journal.draft().is_blank());

    // The passcode leads to the same key.
    let found = journal.sealed_key().unwrap().open(&secret("walnut")).unwrap();
    assert_eq!(found.as_bytes(), key.as_bytes());
    journal.unlock(&storage, found).unwrap();
    assert_sample(&storage, &journal);

    // Locking saves the page first, and then it is all gone from view.
    journal.set_text("Rain again, then sun");
    journal.lock(&storage).unwrap();
    assert!(journal.is_locked());
    assert!(journal.draft().is_blank());
    assert_eq!(journal.entries().count(), 0);
    assert_eq!(open_with(&storage, &key).draft().text, "Rain again, then sun");
}

#[test]
fn nothing_can_be_written_while_locked_or_busy() {
    let (storage, _db) = storage();
    write_sample(&storage);
    let mut busy = Journal::load(&storage, day(20)).unwrap();
    busy.freeze();
    let key = lock::turn_on(&storage, &secret("walnut")).unwrap();
    let before = storage.journal_rows().unwrap();

    // Otherwise this would put a readable row into the encrypted journal.
    busy.set_text("Too late");
    assert!(busy.save(&storage).is_err());
    assert!(busy.add_photo(&storage, b"photo").is_err());
    assert!(busy.remove_photo(&storage, busy.draft().photos[0]).is_err());

    let mut locked = Journal::load(&storage, day(20)).unwrap();
    locked.set_text("Unseen");
    assert!(locked.save(&storage).is_err());
    assert!(locked.add_photo(&storage, b"photo").is_err());

    assert_eq!(storage.journal_rows().unwrap(), before);
    assert_sample(&storage, &open_with(&storage, &key));
}

#[test]
fn no_readable_text_is_left_in_the_database() {
    let (storage, db) = storage();
    let mut journal = Journal::load(&storage, day(1)).unwrap();
    // Growing, shrinking and removed entries leave gaps all over the file.
    for round in 0..4usize {
        for d in 0..60 {
            let date = day(1) - Days::new(d);
            journal.open(&storage, date, day(1)).unwrap();
            let words = (d as usize * 37 + round * 101) % 400;
            journal.set_text(&"otter ".repeat(if words < 40 { 0 } else { words }));
            if round == 1 && d % 7 == 0 {
                journal.add_photo(&storage, &b"otter".repeat(3_000)).unwrap();
            }
            if round == 2 && d % 14 == 0 {
                let photo = journal.draft().photos[0];
                journal.remove_photo(&storage, photo).unwrap();
            }
        }
    }
    journal.save(&storage).unwrap();
    assert!(holds(db.path(), b"otter"));

    let key = lock::turn_on(&storage, &secret("walnut")).unwrap();
    assert!(!holds(db.path(), b"otter"));
    assert!(!holds(db.path(), b"\"mood\""));
    assert!(!holds(db.path(), key.as_bytes()));

    // What is written from now on is encrypted from the start.
    let mut journal = Journal::load(&storage, day(1)).unwrap();
    journal.unlock(&storage, key).unwrap();
    journal.set_text("another otter");
    journal.add_photo(&storage, b"otter").unwrap();
    assert!(!holds(db.path(), b"otter"));
}

#[test]
fn the_passcode_can_be_changed() {
    let (storage, _db) = storage();
    write_sample(&storage);
    let key = lock::turn_on(&storage, &secret("walnut")).unwrap();
    storage.set_journal_fingerprint(Some(b"sealed by the phone")).unwrap();
    let rows = storage.journal_rows().unwrap();

    let error = lock::change(&storage, &secret("wrong!"), &secret("hazelnut")).err().unwrap();
    assert_eq!(error.to_string(), "wrong passcode");
    lock::change(&storage, &secret("walnut"), &secret("hazelnut")).unwrap();

    let stored = storage.journal_lock().unwrap().unwrap();
    assert!(stored.open(&secret("walnut")).is_err());
    assert_eq!(stored.open(&secret("hazelnut")).unwrap().as_bytes(), key.as_bytes());
    // Neither the journal nor fingerprint unlock had to be set up again.
    assert_eq!(storage.journal_rows().unwrap(), rows);
    assert!(storage.journal_fingerprint().unwrap().is_some());
}

#[test]
fn the_passcode_can_be_turned_off() {
    let (storage, _db) = storage();
    write_sample(&storage);
    let rows = storage.journal_rows().unwrap();
    lock::turn_on(&storage, &secret("walnut")).unwrap();
    assert!(lock::turn_on(&storage, &secret("walnut")).is_err(), "already on");
    storage.set_journal_fingerprint(Some(b"sealed by the phone")).unwrap();

    assert!(lock::turn_off(&storage, &secret("wrong!")).is_err());
    assert!(storage.journal_lock().unwrap().is_some());

    lock::turn_off(&storage, &secret("walnut")).unwrap();
    assert_eq!(storage.journal_rows().unwrap(), rows);
    assert!(storage.journal_fingerprint().unwrap().is_none());
    let journal = Journal::load(&storage, day(20)).unwrap();
    assert!(!journal.has_passcode());
    assert_sample(&storage, &journal);
}

#[test]
fn a_damaged_entry_stops_the_passcode_from_being_turned_off() {
    let (storage, _db) = storage();
    write_sample(&storage);
    let key = lock::turn_on(&storage, &secret("walnut")).unwrap();
    // Swapping two sealed rows is noticed as well.
    let rows = storage.journal_rows().unwrap();
    storage.put_journal_row(rows[0].0, &rows[1].1).unwrap();

    assert!(lock::turn_off(&storage, &secret("walnut")).is_err());
    assert!(storage.journal_lock().unwrap().is_some(), "all or nothing");
    let journal = open_with(&storage, &key);
    assert_eq!(journal.entries().count(), 1, "the other day can still be read");
}

#[test]
fn erasing_removes_the_journal_and_its_passcode() {
    let (storage, _db) = storage();
    write_sample(&storage);
    lock::turn_on(&storage, &secret("walnut")).unwrap();
    storage.set_journal_fingerprint(Some(b"sealed by the phone")).unwrap();
    storage.clear_journal().unwrap();
    assert!(storage.journal_rows().unwrap().is_empty());
    assert!(storage.photo_ids().unwrap().is_empty());
    assert!(storage.journal_fingerprint().unwrap().is_none());
    assert!(!Journal::load(&storage, day(20)).unwrap().has_passcode());
}

#[test]
fn a_backup_keeps_a_locked_journal_locked() {
    let (from, _db) = storage();
    write_sample(&from);
    lock::turn_on(&from, &secret("walnut")).unwrap();
    from.set_journal_fingerprint(Some(b"sealed by the phone")).unwrap();

    let json = backup::to_json(&from, now()).unwrap();
    for text in ["otter", "\"mood\"", "fingerprint", "biometric"] {
        assert!(!json.contains(text), "{text} is readable");
    }

    let dir = tempdir().unwrap();
    let path = dir.path().join("backup");
    backup::write_encrypted(&from, &path, secret("correct horse"), now()).unwrap();

    // This device has a journal, a passcode and a fingerprint of its own.
    let (to, _db2) = storage();
    write_sample(&to);
    lock::turn_on(&to, &secret("chestnut")).unwrap();
    to.set_journal_fingerprint(Some(b"sealed by this phone")).unwrap();
    backup::restore(&to, &path, &secret("correct horse")).unwrap();

    assert!(to.journal_fingerprint().unwrap().is_none());
    let stored = to.journal_lock().unwrap().unwrap();
    assert!(stored.open(&secret("chestnut")).is_err());
    let key = stored.open(&secret("walnut")).unwrap();
    assert_sample(&to, &open_with(&to, &key));
}

#[test]
fn restoring_an_open_journal_removes_the_passcode() {
    let (from, _db) = storage();
    write_sample(&from);
    let copy = backup::parse(&backup::to_json(&from, now()).unwrap()).unwrap();

    let (to, _db2) = storage();
    lock::turn_on(&to, &secret("chestnut")).unwrap();
    to.replace_all(&copy).unwrap();
    assert!(!Journal::load(&to, day(20)).unwrap().has_passcode());
}

#[test]
fn bad_locks_reject_the_backup() {
    let (from, _db) = storage();
    write_sample(&from);
    lock::turn_on(&from, &secret("walnut")).unwrap();
    let good = backup::to_json(&from, now()).unwrap();
    assert!(backup::parse(&good).is_ok());
    for (from, to) in [
        ("\"work_factor\": 17", "\"work_factor\": 40"),
        ("\"salt\": \"", "\"salt\": \"AAAA"),
        ("\"sealed\": \"", "\"sealed\": \"?"),
        ("\"sealed\"", "\"text\""),
        ("\"lock\"", "\"luck\""),
    ] {
        assert!(good.contains(from), "{from} is not in the sample");
        assert!(backup::parse(&good.replace(from, to)).is_err(), "{to} was accepted");
    }
}
