use chrono::{Days, NaiveDate};
use habit_stack_rs::insights::{self, Moods};
use habit_stack_rs::model::{Habit, HabitEntry, HabitStatus};

/// A Friday.
fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 3, 20).unwrap()
}

fn ago(days: u64) -> NaiveDate {
    today() - Days::new(days)
}

fn moods(days: impl IntoIterator<Item = (u64, u8)>) -> Moods {
    days.into_iter().map(|(d, mood)| (ago(d), mood)).collect()
}

fn habit() -> Habit {
    let mut habit = Habit::new("Run", None);
    habit.created_at = ago(200);
    habit
}

fn done(habit: &Habit, days: impl IntoIterator<Item = u64>) -> Vec<HabitEntry> {
    let entry = |d| HabitEntry::new(habit.id, ago(d), HabitStatus::Done);
    days.into_iter().map(entry).collect()
}

#[test]
fn a_week_of_moods_is_enough_to_start_with() {
    assert!(!insights::has_enough(&moods((0..6).map(|d| (d, 3))), today()));
    assert!(insights::has_enough(&moods((0..7).map(|d| (d, 3))), today()));
    // Long ago does not count.
    assert!(!insights::has_enough(&moods((90..120).map(|d| (d, 3))), today()));
}

#[test]
fn the_last_thirty_days_include_the_empty_ones() {
    let moods = moods([(0, 5), (29, 2), (30, 1)]);
    let recent = insights::recent(&moods, today());
    assert_eq!(recent.len(), 30);
    assert_eq!(recent[0], (ago(29), Some(2)));
    assert_eq!(recent[1], (ago(28), None));
    assert_eq!(recent[29], (today(), Some(5)));

    let average = insights::recent_average(&moods, today());
    assert_eq!((average.mood, average.days), (3.5, 2));
}

#[test]
fn weekdays_need_more_than_one_day() {
    // Two Fridays, one Thursday, and a Friday too long ago.
    let week = insights::by_weekday(&moods([(0, 5), (7, 2), (1, 1), (91, 1)]), today());
    assert_eq!(week[4].unwrap().mood, 3.5);
    assert_eq!(week[3], None);
    assert_eq!(week[0], None);
}

#[test]
fn a_habit_is_compared_once_both_sides_have_five_days() {
    let habit = habit();
    // Happy on even days, and on those the habit was done.
    let moods = moods((1..=11).map(|d| (d, if d % 2 == 0 { 5 } else { 2 })));
    let entries = done(&habit, [2, 4, 6, 8, 10]);
    let found = insights::by_habit(&moods, std::slice::from_ref(&habit), &entries, today());
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].done.mood, found[0].done.days), (5.0, 5));
    assert_eq!((found[0].not_done.mood, found[0].not_done.days), (2.0, 6));

    let entries = done(&habit, [2, 4, 6, 8]);
    assert!(insights::by_habit(&moods, &[habit], &entries, today()).is_empty());
}

#[test]
fn days_that_say_nothing_about_a_habit_are_left_out() {
    let mut habit = habit();
    habit.created_at = ago(12);
    let moods = moods((0..40).map(|d| (d, 3)));
    let mut entries = done(&habit, 1..=5);
    entries.push(HabitEntry::new(habit.id, ago(6), HabitStatus::Skipped));
    entries.push(HabitEntry::new(habit.id, ago(7), HabitStatus::Missed));
    entries.extend(done(&Habit::new("Other", None), 8..=12));

    let found = insights::by_habit(&moods, &[habit], &entries, today());
    // Not today, which is not over; not the skipped day; not before it began.
    assert_eq!((found[0].done.days, found[0].not_done.days), (5, 6));
}
