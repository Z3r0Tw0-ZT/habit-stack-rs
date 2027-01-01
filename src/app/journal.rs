//! Callbacks behind the Journal tab.
//!
//! These have their own push functions instead of going through `push_state`,
//! which re-sends everything: doing that on each keystroke would move the
//! cursor and rebuild the page being typed on.

use super::{background, insights, model, pet, plural, AppWindow, Ctx, JournalEditor, JournalItem, JournalPhoto};
use crate::journal::MOODS;
use crate::photos;
use crate::view_model::AppState;
use chrono::NaiveDate;
use image::RgbImage;
use slint::{ComponentHandle, Image, Model, Rgb8Pixel, SharedPixelBuffer, Timer, TimerMode};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use uuid::Uuid;

/// How long typing has to pause before it is saved.
const AUTOSAVE: Duration = Duration::from_secs(1);

/// Entries listed before "Show more".
const PAGE: i32 = 40;

/// Longest side of a picture shown as a tile, in pixels: enough for the
/// sharpest phone screens.
const TILE_SIDE: u32 = 480;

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
    push_photos(app, state);
}

/// Shows the page's photos, reusing those already on screen and filling in the
/// others as soon as they are decoded.
fn push_photos(app: &AppWindow, state: &AppState) {
    let shown: Vec<JournalPhoto> = app.get_journal_photos().iter().collect();
    let ids = &state.journal.draft().photos;
    app.set_journal_photos(model(
        ids.iter()
            .map(|id| {
                let id = id.to_string();
                shown
                    .iter()
                    .find(|photo| photo.id == id.as_str())
                    .cloned()
                    .unwrap_or_else(|| JournalPhoto {
                        id: id.into(),
                        picture: Image::default(),
                    })
            })
            .collect(),
    ));
    for id in ids {
        let id_text = id.to_string();
        if shown.iter().any(|photo| photo.id == id_text.as_str()) {
            continue;
        }
        decode_photo(app, state, *id, TILE_SIDE, move |app, picture| {
            // The page may have been turned in the meantime.
            let photos = app.get_journal_photos();
            let row = photos.iter().position(|photo| photo.id == id_text.as_str());
            if let Some(row) = row {
                let id = id_text.as_str().into();
                photos.set_row_data(row, JournalPhoto { id, picture });
            }
        });
    }
}

/// Opens a stored photo without holding up the UI. One that turns out to be
/// unreadable stays blank.
fn decode_photo(
    app: &AppWindow,
    state: &AppState,
    id: Uuid,
    max_side: u32,
    show: impl FnOnce(&AppWindow, Image) + 'static,
) {
    let Ok(jpeg) = state.journal.photo(&state.storage, id) else { return };
    let weak = app.as_weak();
    background::run(
        move || photos::decode(&jpeg, max_side),
        move |picture| {
            if let (Some(app), Ok(picture)) = (weak.upgrade(), picture) {
                show(&app, to_image(&picture));
            }
        },
    );
}

fn to_image(picture: &RgbImage) -> Image {
    Image::from_rgb8(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
        picture.as_raw(),
        picture.width(),
        picture.height(),
    ))
}

/// Adds a picked picture to the page of `date`, turning back to it if needed.
fn add_photo(
    ctx: &Ctx,
    date: NaiveDate,
    read: impl FnOnce() -> anyhow::Result<Vec<u8>> + Send + 'static,
) {
    ctx.run(|app, state| push_editor(app, state, "Adding the photo…"));
    let ctx = ctx.clone();
    background::run(
        move || photos::prepare(&read()?),
        move |jpeg| {
            ctx.run(|app, state| {
                let added = jpeg.and_then(|jpeg| {
                    if state.journal.draft().date != date {
                        state.journal.open(&state.storage, date, state.today)?;
                        push_page(app, state);
                    }
                    state.journal.add_photo(&state.storage, &jpeg)
                });
                match added {
                    Ok(()) => push_editor(app, state, "Saved"),
                    Err(e) => push_editor(app, state, &format!("Could not add the photo: {e}")),
                }
                push_photos(app, state);
                push_list(app, state);
                pet::sync(app, state);
            });
        },
    );
}

/// Shows the "open file" window without blocking the app.
#[cfg(not(target_os = "android"))]
async fn pick_photo(ctx: Ctx, date: NaiveDate) {
    let mut dialog =
        rfd::AsyncFileDialog::new().add_filter("Photos", &["jpg", "jpeg", "png", "webp"]);
    if let Some(dir) = directories::UserDirs::new().and_then(|d| Some(d.picture_dir()?.to_owned())) {
        dialog = dialog.set_directory(dir);
    }
    if let Some(file) = dialog.pick_file().await {
        let path = file.path().to_path_buf();
        add_photo(&ctx, date, move || Ok(std::fs::read(path)?));
    }
}

fn push_list(app: &AppWindow, state: &AppState) {
    let query = app.get_journal_query();
    let limit = app.get_journal_limit().max(PAGE);
    let (hits, total) = state.journal.search(&query, limit as usize);

    app.set_journal_items(model(
        hits.iter()
            .map(|hit| {
                let mut label = date_label(hit.entry.date, state.today);
                if !hit.entry.photos.is_empty() {
                    label += " · ";
                    label += &plural(hit.entry.photos.len() as u32, "photo");
                }
                JournalItem {
                    date: hit.entry.date.to_string().into(),
                    label: label.into(),
                    mood: hit.entry.mood_emoji().into(),
                    snippet: hit.snippet.as_str().into(),
                }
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
    insights::push(app, state);
}

/// A word about the page, under it.
pub(super) fn push_status(app: &AppWindow, state: &AppState, status: &str) {
    push_editor(app, state, status);
}

pub(super) fn save(app: &AppWindow, state: &mut AppState) {
    if !state.journal.is_unsaved() {
        return;
    }
    match state.journal.save(&state.storage) {
        Ok(()) => push_editor(app, state, "Saved"),
        Err(e) => push_editor(app, state, &format!("Could not save: {e}")),
    }
    push_list(app, state);
    pet::sync(app, state);
}

pub(super) fn wire(app: &AppWindow, ctx: &Ctx) {
    app.set_journal_mood_emojis(model(MOODS.iter().map(|(emoji, _)| (*emoji).into()).collect()));
    app.set_journal_mood_labels(model(MOODS.iter().map(|(_, label)| (*label).into()).collect()));
    app.set_journal_limit(PAGE);
    app.set_journal_most_photos(photos::MAX_PER_ENTRY as i32);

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

    wire_photos(app, ctx);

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

    app.on_insights_shown({
        let ctx = ctx.clone();
        move || ctx.run(|app, state| insights::push(app, state))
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

}

fn wire_photos(app: &AppWindow, ctx: &Ctx) {
    // The page a photo was asked for, which midnight can change before the
    // Android activity hands it over.
    let asked_on = Rc::new(Cell::new(None::<NaiveDate>));

    app.on_journal_photo_requested({
        let ctx = ctx.clone();
        let asked_on = asked_on.clone();
        move || {
            let opening = ctx.clone();
            ctx.run(|app, state| {
                save(app, state);
                let date = state.journal.draft().date;
                asked_on.set(Some(date));
                #[cfg(target_os = "android")]
                let opened = {
                    opening.watch.borrow_mut().picking();
                    crate::android_jni::open_photo_picker()
                };
                #[cfg(not(target_os = "android"))]
                let opened = slint::spawn_local(pick_photo(opening, date));
                if let Err(e) = opened {
                    push_editor(app, state, &format!("Could not add a photo: {e}"));
                }
            });
        }
    });

    #[cfg(target_os = "android")]
    app.on_journal_photo_picked({
        let ctx = ctx.clone();
        move || {
            if let (Some(date), Some(photo)) =
                (asked_on.take(), crate::android_jni::take_picked_photo())
            {
                add_photo(&ctx, date, move || Ok(photo));
            }
        }
    });

    app.on_journal_photo_opened({
        let ctx = ctx.clone();
        move |id| {
            ctx.run(|app, state| {
                let Ok(photo) = Uuid::parse_str(&id) else { return };
                // The tile's own picture is already up; this one is sharper.
                decode_photo(app, state, photo, u32::MAX, move |app, picture| {
                    if app.get_viewed_photo().id == id {
                        app.set_viewed_photo(JournalPhoto { id, picture });
                    }
                });
            });
        }
    });

    app.on_journal_photo_removed({
        let ctx = ctx.clone();
        move |id| {
            ctx.run(|app, state| {
                let Ok(id) = Uuid::parse_str(&id) else { return };
                match state.journal.remove_photo(&state.storage, id) {
                    Ok(()) => push_editor(app, state, "Saved"),
                    Err(e) => push_editor(app, state, &format!("Could not remove it: {e}")),
                }
                push_photos(app, state);
                push_list(app, state);
                pet::sync(app, state);
            });
        }
    });
}

fn open(app: &AppWindow, state: &mut AppState, date: NaiveDate) {
    let today = state.today;
    match state.journal.open(&state.storage, date, today) {
        Ok(()) => {
            push_all(app, state);
            pet::sync(app, state);
        }
        // Stays on the page, so the unsaved text is still there.
        Err(e) => push_editor(app, state, &format!("Could not save: {e}")),
    }
}
