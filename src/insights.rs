//! What the journal's moods have to say, as plain calculations.
//!
//! Everything here is an average over days, and none of it shows that one thing
//! caused another. The wording in the UI has to stay just as careful.

use crate::model::{Habit, HabitEntry, HabitStatus};
use chrono::{Datelike, Days, NaiveDate};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Days in the day-by-day chart.
pub const RECENT_DAYS: u64 = 30;
/// Days that count towards the averages.
pub const SPAN_DAYS: u64 = 90;

/// Fewer moods than this say more about single days than about the user.
pub const MIN_DAYS: usize = 7;
/// The same for one weekday, and for each side of a habit's comparison.
const MIN_WEEKDAY_DAYS: u32 = 2;
pub const MIN_HABIT_DAYS: u32 = 5;

/// Moods from 1 to 5, by day.
pub type Moods = BTreeMap<NaiveDate, u8>;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Average {
    pub mood: f32,
    pub days: u32,
}

impl Average {
    fn of(moods: impl IntoIterator<Item = u8>) -> Self {
        let (mut sum, mut days) = (0, 0);
        for mood in moods {
            sum += u32::from(mood);
            days += 1;
        }
        Self {
            mood: if days == 0 { 0.0 } else { sum as f32 / days as f32 },
            days,
        }
    }
}

/// The first of `days` days that end today.
pub fn first_of(days: u64, today: NaiveDate) -> NaiveDate {
    today - Days::new(days - 1)
}

/// The moods in the last `days` days.
fn within(moods: &Moods, days: u64, today: NaiveDate) -> impl Iterator<Item = (NaiveDate, u8)> {
    moods
        .range(first_of(days, today)..=today)
        .map(|(date, mood)| (*date, *mood))
}

/// Whether there is enough to draw anything from.
pub fn has_enough(moods: &Moods, today: NaiveDate) -> bool {
    within(moods, SPAN_DAYS, today).count() >= MIN_DAYS
}

/// Every one of the last 30 days, oldest first, with its mood if it has one.
pub fn recent(moods: &Moods, today: NaiveDate) -> Vec<(NaiveDate, Option<u8>)> {
    first_of(RECENT_DAYS, today)
        .iter_days()
        .take(RECENT_DAYS as usize)
        .map(|date| (date, moods.get(&date).copied()))
        .collect()
}

pub fn recent_average(moods: &Moods, today: NaiveDate) -> Average {
    Average::of(within(moods, RECENT_DAYS, today).map(|(_, mood)| mood))
}

/// The average mood per weekday, Monday first. `None` where there are too few.
pub fn by_weekday(moods: &Moods, today: NaiveDate) -> [Option<Average>; 7] {
    std::array::from_fn(|weekday| {
        let average = Average::of(
            within(moods, SPAN_DAYS, today)
                .filter(|(date, _)| date.weekday().num_days_from_monday() as usize == weekday)
                .map(|(_, mood)| mood),
        );
        (average.days >= MIN_WEEKDAY_DAYS).then_some(average)
    })
}

/// The average mood on days a habit was done, next to the days it was not.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub habit_id: Uuid,
    pub done: Average,
    pub not_done: Average,
}

/// A comparison for each habit that has enough days on both sides. `entries`
/// has to cover the last `SPAN_DAYS` days.
pub fn by_habit(
    moods: &Moods,
    habits: &[Habit],
    entries: &[HabitEntry],
    today: NaiveDate,
) -> Vec<Comparison> {
    habits
        .iter()
        .filter_map(|habit| {
            let status_on: BTreeMap<NaiveDate, HabitStatus> = entries
                .iter()
                .filter(|entry| entry.habit_id == habit.id)
                .map(|entry| (entry.date, entry.status))
                .collect();
            let (mut done, mut not_done) = (Vec::new(), Vec::new());
            for (date, mood) in within(moods, SPAN_DAYS, today) {
                match status_on.get(&date) {
                    Some(HabitStatus::Done) => done.push(mood),
                    // Deliberately left out of that day, so it is neither.
                    Some(HabitStatus::Skipped) => {}
                    // Before there was a habit it could not be done, and today
                    // it still can be.
                    _ if date < habit.created_at || date == today => {}
                    _ => not_done.push(mood),
                }
            }
            let (done, not_done) = (Average::of(done), Average::of(not_done));
            (done.days >= MIN_HABIT_DAYS && not_done.days >= MIN_HABIT_DAYS).then_some(
                Comparison {
                    habit_id: habit.id,
                    done,
                    not_done,
                },
            )
        })
        .collect()
}
