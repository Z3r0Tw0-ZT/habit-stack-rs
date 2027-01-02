use chrono::{Duration, NaiveDate};
use habit_stack_rs::backup;
use habit_stack_rs::journal::Journal;
use habit_stack_rs::model::Habit;
use habit_stack_rs::storage::Storage;
use tempfile::NamedTempFile;

fn day(d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, d).unwrap()
}

fn storage() -> (Storage, NamedTempFile) {
    let db = NamedTempFile::new().unwrap();
    (Storage::new(db.path()).unwrap(), db)
}

/// A journal open at 20 March with `texts` written on the days before it.
fn journal_with(storage: &Storage, texts: &[(u32, &str)]) -> Journal {
    let mut journal = Journal::load(storage, day(20)).unwrap();
    for (d, text) in texts {
        journal.open(storage, day(*d), day(20)).unwrap();
        journal.set_text(text);
    }
    journal.open(storage, day(20), day(20)).unwrap();
    journal
}

#[test]
fn an_entry_survives_a_reload() {
    let (storage, _db) = storage();
    let mut journal = Journal::load(&storage, day(20)).unwrap();
    journal.set_text("Long walk.\nRain at the end.");
    journal.toggle_mood(4);
    journal.next_prompt();
    let prompt = journal.draft().prompt.clone();
    assert!(journal.is_unsaved());
    journal.save(&storage).unwrap();
    assert!(!journal.is_unsaved());

    let journal = Journal::load(&storage, day(20)).unwrap();
    assert_eq!(journal.draft().text, "Long walk.\nRain at the end.");
    assert_eq!(journal.draft().mood, Some(4));
    assert_eq!(journal.draft().prompt, prompt);
}

#[test]
fn turning_the_page_saves_the_one_before_it() {
    let (storage, _db) = storage();
    let journal = journal_with(&storage, &[(18, "Thursday-ish"), (19, "Yesterday")]);
    assert_eq!(journal.draft().text, "", "today is still blank");

    let journal = Journal::load(&storage, day(18)).unwrap();
    assert_eq!(journal.draft().text, "Thursday-ish");
    assert_eq!(journal.entries().count(), 2);
}

#[test]
fn the_future_cannot_be_opened() {
    let (storage, _db) = storage();
    let mut journal = Journal::load(&storage, day(20)).unwrap();
    journal.open(&storage, day(21), day(20)).unwrap();
    assert_eq!(journal.draft().date, day(20));
}

#[test]
fn an_emptied_entry_is_removed_but_a_mood_alone_is_kept() {
    let (storage, _db) = storage();
    let mut journal = journal_with(&storage, &[(20, "Something")]);

    journal.toggle_mood(2);
    journal.set_text("  \n");
    journal.save(&storage).unwrap();
    assert_eq!(storage.journal_rows().unwrap().len(), 1);

    // The same mood again clears it, which leaves nothing.
    journal.toggle_mood(2);
    journal.save(&storage).unwrap();
    assert!(storage.journal_rows().unwrap().is_empty());
    assert_eq!(journal.entries().count(), 0);

    // A prompt nobody answered is not an entry.
    journal.next_prompt();
    journal.save(&storage).unwrap();
    assert!(storage.journal_rows().unwrap().is_empty());
}

#[test]
fn search_finds_text_and_prompts_newest_first() {
    let (storage, _db) = storage();
    let mut journal = journal_with(
        &storage,
        &[(3, "Ran by the RIVER"), (9, "Stayed in"), (12, "The river froze")],
    );

    let dates = |query: &str, limit| {
        let (hits, total) = journal.search(query, limit);
        (hits.iter().map(|h| h.entry.date).collect::<Vec<_>>(), total)
    };
    assert_eq!(dates(" river ", 10), (vec![day(12), day(3)], 2));
    assert_eq!(dates("", 2), (vec![day(12), day(9)], 3), "limited, but counted");
    assert_eq!(dates("mountain", 10), (vec![], 0));

    journal.open(&storage, day(9), day(20)).unwrap();
    journal.next_prompt();
    journal.save(&storage).unwrap();
    let prompt = journal.draft().prompt.clone().unwrap();
    let (hits, _) = journal.search(&prompt, 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].snippet, prompt, "shows what matched");
}

#[test]
fn one_unreadable_day_does_not_hide_the_others() {
    let (storage, _db) = storage();
    journal_with(&storage, &[(18, "Fine")]);
    storage.put_journal_row(day(19), b"not json").unwrap();
    let journal = Journal::load(&storage, day(20)).unwrap();
    assert_eq!(journal.entries().count(), 1);
}

#[test]
fn a_backup_carries_the_journal() {
    let (from, _db) = storage();
    let mut journal = journal_with(&from, &[(1, "First \"quoted\" day 🌱"), (2, "Second")]);
    journal.open(&from, day(3), day(20)).unwrap();
    journal.toggle_mood(5);
    journal.save(&from).unwrap();

    let now = day(20).and_hms_opt(9, 0, 0).unwrap();
    let json = backup::to_json(&from, now).unwrap();
    let (to, _db2) = storage();
    journal_with(&to, &[(15, "Replaced")]);
    to.replace_all(&backup::parse(&json).unwrap()).unwrap();

    assert_eq!(to.journal_rows().unwrap(), from.journal_rows().unwrap());
    assert_eq!(backup::to_json(&to, now).unwrap(), json);
}

#[test]
fn a_backup_from_before_the_journal_leaves_it_alone() {
    let (old, _db) = storage();
    old.create_habit(&Habit::new("Read", None)).unwrap();
    let now = day(20).and_hms_opt(9, 0, 0).unwrap();
    let json = backup::to_json(&old, now)
        .unwrap()
        .replace("\"format_version\": 2", "\"format_version\": 1");

    let (to, _db2) = storage();
    journal_with(&to, &[(15, "Kept")]);
    to.replace_all(&backup::parse(&json).unwrap()).unwrap();
    assert_eq!(to.list_habits(true).unwrap()[0].name, "Read");
    assert_eq!(to.journal_rows().unwrap().len(), 1);
}

#[test]
fn bad_journal_values_reject_the_backup() {
    let (from, _db) = storage();
    let mut journal = journal_with(&from, &[]);
    journal.set_text("Text");
    journal.toggle_mood(5);
    journal.save(&from).unwrap();
    let now = day(20).and_hms_opt(9, 0, 0).unwrap() + Duration::hours(1);
    let good = backup::to_json(&from, now).unwrap();
    assert!(backup::parse(&good).is_ok());
    for (from, to) in [
        ("\"mood\": 5", "\"mood\": 6"),
        ("\"text\": \"Text\"", "\"text\": null"),
        ("\"date\": \"2026-03-20\"", "\"date\": \"someday\""),
        ("\"journal\"", "\"jornal\""),
    ] {
        assert!(good.contains(from), "{from} is not in the sample");
        assert!(backup::parse(&good.replace(from, to)).is_err(), "{to} was accepted");
    }
}
