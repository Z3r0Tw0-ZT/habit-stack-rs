//! Fills in the "Insights" section of the Journal tab.

use super::{color_of, model, plural, AppWindow, InsightsView, MoodComparison, MoodPoint};
use crate::insights::{self, Average, Moods};
use crate::journal::MOODS;
use crate::view_model::{habit_color, AppState, WeekStart};
use chrono::NaiveDate;

const WEEKDAYS: [(&str, &str); 7] = [
    ("Mon", "Mondays"),
    ("Tue", "Tuesdays"),
    ("Wed", "Wednesdays"),
    ("Thu", "Thursdays"),
    ("Fri", "Fridays"),
    ("Sat", "Saturdays"),
    ("Sun", "Sundays"),
];

/// Called when the section is opened, and when what it shows may have changed
/// while it is. A locked journal has no moods to show, which empties it.
pub(super) fn push(app: &AppWindow, state: &AppState) {
    let moods: Moods = state
        .journal
        .entries()
        .filter_map(|entry| Some((entry.date, entry.mood?)))
        .collect();
    let today = state.today;
    if !insights::has_enough(&moods, today) {
        let text = format!(
            "Once you have noted your mood on {} days, you can see here how they compare.",
            insights::MIN_DAYS
        );
        return app.set_insights(InsightsView {
            missing: text.into(),
            ..Default::default()
        });
    }

    app.set_insights(InsightsView {
        missing: "".into(),
        recent: model(recent_points(&moods, today)),
        recent_summary: average_line(insights::recent_average(&moods, today)).into(),
        weekdays: model(weekday_points(&moods, today, state.week_start)),
        habits: model(comparisons(state, &moods)),
        habits_note: format!(
            "A habit appears here after {} days with it and {} without, all with a mood.",
            insights::MIN_HABIT_DAYS,
            insights::MIN_HABIT_DAYS
        )
        .into(),
    });
}

fn average_line(average: Average) -> String {
    match average.days {
        0 => "No moods in the last 30 days".to_string(),
        days => format!("{:.1} on average, over {}", average.mood, plural(days, "day")),
    }
}

fn recent_points(moods: &Moods, today: NaiveDate) -> Vec<MoodPoint> {
    insights::recent(moods, today)
        .into_iter()
        .enumerate()
        .map(|(i, (date, mood))| {
            let day = date.format("%a, %-d %b");
            MoodPoint {
                mood: mood.unwrap_or(0).into(),
                label: match i {
                    0 | 10 | 20 => date.format("%-d %b").to_string(),
                    _ if date == today => "Today".to_string(),
                    _ => String::new(),
                }
                .into(),
                detail: match mood {
                    Some(mood) => format!("{day} · {}", MOODS[usize::from(mood) - 1].1),
                    None => format!("{day} · No mood"),
                }
                .into(),
            }
        })
        .collect()
}

fn weekday_points(moods: &Moods, today: NaiveDate, start: WeekStart) -> Vec<MoodPoint> {
    let averages = insights::by_weekday(moods, today);
    let first = if start == WeekStart::Sunday { 6 } else { 0 };
    (0..7)
        .map(|i| (first + i) % 7)
        .map(|day| {
            let (short, long) = WEEKDAYS[day];
            MoodPoint {
                mood: averages[day].map_or(0.0, |average| average.mood),
                label: short.into(),
                detail: match averages[day] {
                    Some(Average { mood, days }) => {
                        format!("{long} · {mood:.1} on average, over {}", plural(days, "day"))
                    }
                    None => format!("{long} · Too few moods yet"),
                }
                .into(),
            }
        })
        .collect()
}

fn comparisons(state: &AppState, moods: &Moods) -> Vec<MoodComparison> {
    let ids: Vec<_> = state.habits.iter().map(|habit| habit.id).collect();
    let first = insights::first_of(insights::SPAN_DAYS, state.today);
    // Without its check-ins every habit would seem never to have been done, so
    // a failure shows none at all.
    let Ok(entries) = state.storage.entries_for_period(&ids, first, state.today) else {
        return Vec::new();
    };
    insights::by_habit(moods, &state.habits, &entries, state.today)
        .into_iter()
        .filter_map(|found| {
            let habit = state.habits.iter().find(|habit| habit.id == found.habit_id)?;
            Some(MoodComparison {
                name: habit.name.as_str().into(),
                emoji: habit.emoji.clone().unwrap_or_default().into(),
                color: color_of(habit_color(habit)),
                done: found.done.mood,
                not_done: found.not_done.mood,
                summary: format!(
                    "{:.1} on {} with it, {:.1} on {} without",
                    found.done.mood,
                    plural(found.done.days, "day"),
                    found.not_done.mood,
                    plural(found.not_done.days, "day"),
                )
                .into(),
            })
        })
        .collect()
}
