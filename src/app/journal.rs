//! Callbacks behind the Journal tab.
//!
//! These have their own push functions instead of going through `push_state`,
//! which re-sends everything: doing that on each keystroke would move the
//! cursor and rebuild the page being typed on.

use super::{model, AppWindow, Ctx, JournalEditor, JournalItem};
use crate::journal::MOODS;
use crate::view_model::AppState;
use chrono::NaiveDate;
use slint::{Timer, TimerMode};
use std::rc::Rc;
use std::time::Duration;

/// How long typing has to pause before it is saved.
const AUTOSAVE: Duration = Duration::from_secs(1);

/// Entries listed before "Show more".
const PAGE: i32 = 40;

fn date_label(date: NaiveDate, today: NaiveDate) -> String {
    match (today - date).num_days() {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ => date.format("%a, %-d %b %Y").to_string(),
    }
}

/// Everything about the page being written except its text.
fn push_editor(app: &AppWindow, state: &AppState, status: &str) {
    let draft = state.journal.draft();
    app.set_journal_editor(JournalEditor {
        date_label: date_label(draft.date, state.today).into(),
        is_today: draft.date >= state.today,
        mood: draft.mood.map_or(0, i32::from),
        prompt: draft.prompt.clone().unwrap_or_default().into(),
        status: status.into(),
    });
}

/// Shows another day, replacing the text in the field.
fn push_page(app: &AppWindow, state: &AppState) {
    push_editor(app, state, "");
    app.set_journal_text(state.journal.draft().text.as_str().into());
}

fn push_list(app: &AppWindow, state: &AppState) {
    let query = app.get_journal_query();
    let limit = app.get_journal_limit().max(PAGE);
    let (hits, total) = state.journal.search(&query, limit as usize);

    app.set_journal_items(model(
        hits.iter()
            .map(|hit| JournalItem {
                date: hit.entry.date.to_string().into(),
                label: date_label(hit.entry.date, state.today).into(),
                mood: hit.entry.mood_emoji().into(),
                snippet: hit.snippet.as_str().into(),
            })
            .collect(),
    ));
    app.set_journal_has_more(total > hits.len());
    app.set_journal_items_label(
        match (total, query.trim().is_empty()) {
            (0, true) => "Days you write about are collected here.".to_string(),
            (0, false) => "Nothing found".to_string(),
            (1, _) => "1 entry".to_string(),
            (n, _) => format!("{n} entries"),
        }
        .into(),
    );
}

/// The whole tab, after something other than typing changed it.
pub(super) fn push_all(app: &AppWindow, state: &AppState) {
    push_page(app, state);
    push_list(app, state);
}

fn save(app: &AppWindow, state: &mut AppState) {
    if !state.journal.is_unsaved() {
        return;
    }
    match state.journal.save(&state.storage) {
        Ok(()) => push_editor(app, state, "Saved"),
        Err(e) => push_editor(app, state, &format!("Could not save: {e}")),
    }
    push_list(app, state);
}

pub(super) fn wire(app: &AppWindow, ctx: &Ctx) {
    app.set_journal_mood_emojis(model(MOODS.iter().map(|(emoji, _)| (*emoji).into()).collect()));
    app.set_journal_mood_labels(model(MOODS.iter().map(|(_, label)| (*label).into()).collect()));
    app.set_journal_limit(PAGE);

    // Restarted by every edit, so it fires once the user stops typing.
    let autosave = Rc::new(Timer::default());
    app.on_journal_text_edited({
        let ctx = ctx.clone();
        move |text| {
            ctx.run(|app, state| {
                state.journal.set_text(&text);
                push_editor(app, state, "");
            });
            let ctx = ctx.clone();
            autosave.start(TimerMode::SingleShot, AUTOSAVE, move || ctx.run(save));
        }
    });

    app.on_journal_mood_picked({
        let ctx = ctx.clone();
        move |mood| {
            ctx.run(|app, state| {
                state.journal.toggle_mood(mood.clamp(0, 255) as u8);
                save(app, state);
            });
        }
    });

    app.on_journal_next_prompt({
        let ctx = ctx.clone();
        move || {
            ctx.run(|app, state| {
                state.journal.next_prompt();
                save(app, state);
            });
        }
    });

    app.on_journal_clear_prompt({
        let ctx = ctx.clone();
        move || {
            ctx.run(|app, state| {
                state.journal.clear_prompt();
                save(app, state);
            });
        }
    });

    app.on_journal_day_shift({
        let ctx = ctx.clone();
        move |days| {
            ctx.run(|app, state| {
                let date = state.journal.draft().date + chrono::Duration::days(days.into());
                open(app, state, date);
            });
        }
    });

    app.on_journal_entry_picked({
        let ctx = ctx.clone();
        move |date| {
            ctx.run(|app, state| {
                if let Ok(date) = NaiveDate::parse_from_str(&date, "%Y-%m-%d") {
                    open(app, state, date);
                    app.set_journal_section(0);
                }
            });
        }
    });

    app.on_journal_query_edited({
        let ctx = ctx.clone();
        move || {
            ctx.run(|app, state| {
                app.set_journal_limit(PAGE);
                push_list(app, state);
            });
        }
    });

    app.on_journal_show_more({
        let ctx = ctx.clone();
        move || {
            ctx.run(|app, state| {
                app.set_journal_limit(app.get_journal_limit() + PAGE);
                push_list(app, state);
            });
        }
    });

    // Android may close the app at any time once it is in the background.
    app.on_app_paused({
        let ctx = ctx.clone();
        move || ctx.run(save)
    });
}

fn open(app: &AppWindow, state: &mut AppState, date: NaiveDate) {
    let today = state.today;
    match state.journal.open(&state.storage, date, today) {
        Ok(()) => push_all(app, state),
        // Stays on the page, so the unsaved text is still there.
        Err(e) => push_editor(app, state, &format!("Could not save: {e}")),
    }
}
