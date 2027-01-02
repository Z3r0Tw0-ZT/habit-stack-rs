use chrono::{Days, Duration, NaiveDate, NaiveDateTime};
use habit_stack_rs::backup;
use habit_stack_rs::model::Habit;
use habit_stack_rs::pet::{self, Event, EventKind, Pet, Stage, STORIES};
use habit_stack_rs::storage::Storage;
use habit_stack_rs::view_model::AppState;
use std::collections::HashSet;
use tempfile::NamedTempFile;
use uuid::Uuid;

/// A pet, its storage and the three habits that feed it.
struct Home {
    storage: Storage,
    pet: Pet,
    habits: [Uuid; 3],
    _db: NamedTempFile,
}

fn day(number: u64) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 1).unwrap() + Days::new(number)
}

fn at(number: u64, hour: u32, minute: u32) -> NaiveDateTime {
    day(number).and_hms_opt(hour, minute, 0).unwrap()
}

impl Home {
    fn new() -> Self {
        let db = NamedTempFile::new().unwrap();
        let storage = Storage::new(db.path()).unwrap();
        let pet = Pet::load(&storage, day(0)).unwrap();
        Self {
            storage,
            pet,
            habits: [(); 3].map(|()| Uuid::new_v4()),
            _db: db,
        }
    }

    /// An adult, so adventures are open to it.
    fn grown() -> Self {
        let mut home = Self::new();
        for reference in ["long ago", "longer ago"] {
            home.storage
                .add_pet_event(&Event {
                    date: day(0),
                    kind: EventKind::Habit,
                    reference: reference.into(),
                    xp: 1000,
                    started_at: None,
                })
                .unwrap();
        }
        home.pet = Pet::load(&home.storage, day(1)).unwrap();
        home
    }

    /// The first `done` habits are done at `now`.
    fn sync(&mut self, now: NaiveDateTime, done: usize, wrote: bool) {
        let habits: Vec<_> = self
            .habits
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, i < done))
            .collect();
        self.pet
            .sync(&self.storage, now, now.date(), &habits, wrote)
            .unwrap();
    }
}

#[test]
fn everyone_starts_with_an_egg() {
    let mut home = Home::new();
    let now = at(0, 9, 0);
    home.sync(now, 0, false);
    assert_eq!((home.pet.xp(now), home.pet.stage(now)), (0, Stage::Egg));
    assert_eq!(home.pet.identity().adopted_on, day(0));

    // Loading again finds the same one.
    home.pet.rename(&home.storage, " Mochi ").unwrap();
    home.pet.recolor(&home.storage, 4).unwrap();
    let again = Pet::load(&home.storage, day(9)).unwrap();
    assert_eq!(again.identity(), home.pet.identity());
    assert_eq!((again.identity().name.as_str(), again.identity().color_index), ("Mochi", 4));
}

#[test]
fn names_are_checked() {
    let mut home = Home::new();
    for bad in ["", "   ", "a name that is far too long"] {
        assert!(home.pet.rename(&home.storage, bad).is_err());
    }
    assert!(pet::checked_name("Ünïcödé 🐣 of twenty").is_ok());
    assert!(!home.pet.identity().name.is_empty());
}

#[test]
fn ticking_on_and_off_gains_nothing() {
    let mut home = Home::new();
    let now = at(0, 9, 0);
    for _ in 0..5 {
        home.sync(now, 1, true);
        assert_eq!(home.pet.xp(now), 25);
        home.sync(now, 1, true);
        assert_eq!(home.pet.xp(now), 25, "looking twice counted twice");
        home.sync(now, 0, false);
        assert_eq!(home.pet.xp(now), 0);
    }
}

#[test]
fn missed_days_and_deleted_habits_take_nothing_away() {
    let mut home = Home::new();
    home.sync(at(0, 9, 0), 2, false);
    // One of them is deleted the same day.
    let left = [(home.habits[1], true)];
    home.pet
        .sync(&home.storage, at(0, 10, 0), day(0), &left, false)
        .unwrap();
    assert_eq!(home.pet.xp(at(0, 10, 0)), 20);

    home.sync(at(60, 9, 0), 0, false);
    assert_eq!((home.pet.xp(at(60, 9, 0)), home.pet.energy()), (20, 0));
}

#[test]
fn a_pet_stays_home_on_the_day_it_hatches() {
    let mut home = Home::new();
    let now = at(0, 9, 0);
    home.sync(now, 3, false);
    assert_eq!(home.pet.stage(now), Stage::Hatchling);
    assert!(home.pet.hatched_today(now));
    assert!(home.pet.trips().is_empty());

    let next = at(1, 9, 0);
    home.sync(next, 3, false);
    assert!(!home.pet.hatched_today(next));
    assert!(home.pet.trip_out(next).is_some());
}

#[test]
fn an_adventure_takes_an_hour_and_the_days_energy() {
    let mut home = Home::grown();
    let start = at(1, 9, 0);
    home.sync(start, 2, false);
    assert!(home.pet.trips().is_empty(), "20 of 30 energy is not enough");
    home.sync(start, 2, true);
    let before = home.pet.xp(start);

    let almost = start + Duration::minutes(59);
    assert!(home.pet.trip_out(almost).is_some());
    assert_eq!(home.pet.xp(almost), before);
    let back = start + Duration::minutes(60);
    assert!(home.pet.trip_out(back).is_none());
    assert_eq!(home.pet.xp(back), before + pet::TRIP_XP);

    // Once a day, and undoing the check-ins does not call it off.
    home.sync(back, 3, true);
    home.sync(back, 0, false);
    assert_eq!(home.pet.trips().len(), 1);
    assert_eq!(home.pet.xp(back), 2000 + pet::TRIP_XP);
}

#[test]
fn a_trip_over_midnight_comes_home_before_the_next() {
    let mut home = Home::grown();
    home.sync(at(1, 23, 40), 3, false);
    assert!(home.pet.trip_out(at(2, 0, 10)).is_some());

    home.sync(at(2, 0, 10), 3, false);
    assert_eq!(home.pet.trips().len(), 1);
    home.sync(at(2, 0, 40), 3, false);
    assert_eq!(home.pet.trips().len(), 2);
    assert_eq!(home.pet.trips()[1].date, day(2));
}

#[test]
fn a_clock_set_back_does_not_keep_the_pet_away() {
    let mut home = Home::grown();
    home.sync(at(1, 15, 0), 3, false);
    assert!(home.pet.trip_out(at(1, 9, 0)).is_none());
}

#[test]
fn a_single_habit_is_enough_for_adventures() {
    assert_eq!(Pet::goal(0), 10);
    assert_eq!(Pet::goal(1), 10);
    assert_eq!(Pet::goal(2), 20);
    assert_eq!(Pet::goal(12), 30);
}

#[test]
fn no_story_repeats_before_all_are_told() {
    let mut home = Home::grown();
    for number in 1..=STORIES.len() as u64 + 2 {
        home.sync(at(number, 9, 0), 3, false);
    }
    let told: Vec<_> = home.pet.trips().iter().map(|trip| trip.story).collect();
    let first: HashSet<_> = told[..STORIES.len()].iter().collect();
    assert_eq!(first.len(), STORIES.len());
    assert_eq!(told[STORIES.len()..], [0, 1]);
}

#[test]
fn a_backup_brings_the_pet_back() {
    let mut home = Home::grown();
    home.sync(at(1, 9, 0), 3, true);
    home.pet.rename(&home.storage, "Mochi").unwrap();
    home.storage.create_habit(&Habit::new("Read", None)).unwrap();
    let json = backup::to_json(&home.storage, at(1, 20, 0)).unwrap();

    let mut other = Home::new();
    other.sync(at(0, 9, 0), 1, false);
    other.storage.replace_all(&backup::parse(&json).unwrap()).unwrap();
    let pet = Pet::load(&other.storage, day(1)).unwrap();
    assert_eq!(pet.identity(), home.pet.identity());
    assert_eq!(pet.trips(), home.pet.trips());
    assert_eq!(pet.xp(at(1, 20, 0)), home.pet.xp(at(1, 20, 0)));
}

#[test]
fn an_old_backup_leaves_the_pet_alone() {
    let mut home = Home::new();
    home.sync(at(0, 9, 0), 2, false);
    let old = r#"{"format_version": 1, "created_at": "2026-01-01T10:00:00",
                  "habits": [], "settings": {}}"#;
    let old = backup::parse(old).unwrap();
    assert!(old.pet.is_none());
    home.storage.replace_all(&old).unwrap();
    let pet = Pet::load(&home.storage, day(1)).unwrap();
    assert_eq!(pet.xp(at(1, 9, 0)), 20);
}

#[test]
fn damaged_pets_are_refused() {
    let mut home = Home::grown();
    home.sync(at(1, 9, 0), 3, false);
    let json = backup::to_json(&home.storage, at(1, 20, 0)).unwrap();
    assert!(backup::parse(&json).is_ok());
    for (good, bad) in [
        ("\"name\": \"Pip\"", "\"name\": \" \""),
        ("\"kind\": \"trip\"", "\"kind\": \"heist\""),
        ("\"started_at\": \"2026-03-02T09:00:00\"", "\"started_at\": null"),
        ("\"xp\": 1000", "\"xp\": -5"),
    ] {
        assert!(json.contains(good), "{good}");
        assert!(backup::parse(&json.replace(good, bad)).is_err(), "{bad}");
    }
}

#[test]
fn the_app_feeds_its_pet() {
    let db = NamedTempFile::new().unwrap();
    let mut state = AppState::new(Storage::new(db.path()).unwrap()).unwrap();
    let habit = state.habits[0].id;
    state.toggle_today_for_habit(habit).unwrap();
    assert_eq!(state.pet.energy(), 10);

    state.journal.set_text("A day");
    state.journal.save(&state.storage).unwrap();
    state.sync_pet().unwrap();
    assert_eq!(state.pet.energy(), 25);

    state.toggle_today_for_habit(habit).unwrap();
    assert_eq!(state.pet.energy(), 15);

    assert!(state.pet_shown);
    state.set_pet_shown(false).unwrap();
    state.reload().unwrap();
    assert!(!state.pet_shown);
}
