//! Callbacks behind the journal's passcode, in the Journal tab and in Settings.

use super::fingerprint::{self, Outcome};
use super::{background, journal, AppWindow, Ctx, JournalPhoto, LockStep, LockView};
use crate::crypto::{self, JournalKey};
use crate::journal::lock;
use crate::storage::Storage;
use crate::view_model::AppState;
use age::secrecy::SecretString;
use std::cell::Cell;
use std::rc::Rc;
use std::time::SystemTime;

const JOURNAL_TAB: i32 = 2;

const HINT_OFF: &str = "Encrypts your journal so that only you can read it.";
const HINT_ON: &str = "Your journal is encrypted. It locks by itself after 5 minutes.";
/// The screen is kept out of the list of recent apps, and Android does not
/// tell that apart from a screenshot.
const HINT_ON_ANDROID: &str = "Your journal is encrypted. It locks by itself after 5 minutes, or \
     1 minute after you leave the app. Screenshots of the app are blocked.";

pub(super) fn push_lock(app: &AppWindow, state: &AppState) {
    let on = state.journal.has_passcode();
    app.set_journal_lock(LockView {
        on,
        locked: state.journal.is_locked(),
        hint: match (on, cfg!(target_os = "android")) {
            (false, _) => HINT_OFF,
            (true, false) => HINT_ON,
            (true, true) => HINT_ON_ANDROID,
        }
        .into(),
        can_use_fingerprint: fingerprint::is_available(),
        fingerprint: matches!(state.storage.journal_fingerprint(), Ok(Some(_))),
    });
    #[cfg(target_os = "android")]
    crate::android_jni::hide_from_recents(on);
}

/// The journal was opened, locked or replaced.
pub(super) fn push_all(app: &AppWindow, state: &AppState) {
    push_lock(app, state);
    if state.journal.is_locked() {
        app.set_journal_section(0);
        app.set_journal_query("".into());
        app.set_viewed_photo(JournalPhoto::default());
    }
    journal::push_all(app, state);
}

fn lock_journal(app: &AppWindow, state: &mut AppState) {
    match state.journal.lock(&state.storage) {
        Ok(()) => {
            app.set_unlock_status("".into());
            app.set_offer_fingerprint(false);
            push_all(app, state);
        }
        // Stays open: locking would lose what could not be saved.
        Err(e) => journal::push_status(app, state, &format!("Could not save, so not locked: {e}")),
    }
}

/// Error messages start in lower case, to follow "Could not …:".
fn sentence(error: &anyhow::Error) -> String {
    let text = error.to_string();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => text,
    }
}

/// Runs something that rewrites the journal, with the app covered meanwhile.
/// Afterwards the journal is open if it was before, or if `work` returns a key.
fn rewrite(
    ctx: &Ctx,
    label: &str,
    done: &'static str,
    work: impl FnOnce(&Storage) -> anyhow::Result<Option<JournalKey>> + Send + 'static,
) {
    ctx.run(|app, state| {
        if let Err(e) = state.journal.save(&state.storage) {
            app.set_lock_status(format!("Could not save your journal: {e}").into());
            return;
        }
        state.journal.freeze();
        app.set_journal_busy(label.into());
        let db = state.storage.path().to_path_buf();
        let ctx = ctx.clone();
        background::run(
            move || work(&Storage::new(&db)?),
            move |result| {
                ctx.run(|app, state| {
                    app.set_journal_busy("".into());
                    let (key, message) = match result {
                        Ok(key) => {
                            app.set_lock_step(LockStep::Idle);
                            (key, done.to_string())
                        }
                        // Back to the fields, which still hold what was typed.
                        Err(e) => (None, sentence(&e)),
                    };
                    let message = match state.reload_journal(key) {
                        Ok(()) => message,
                        Err(e) => format!("Could not open your journal: {e}"),
                    };
                    app.set_lock_status(message.into());
                    push_all(app, state);
                });
            },
        );
    });
}

fn ask_fingerprint(app: &AppWindow, state: &AppState) {
    if !state.journal.is_locked() {
        return;
    }
    if let Ok(Some(sealed_key)) = state.storage.journal_fingerprint() {
        app.set_unlock_status("".into());
        if let Err(e) = fingerprint::open(&sealed_key) {
            app.set_unlock_status(sentence(&e).into());
        }
    }
}

fn forget_fingerprint(state: &AppState) {
    let _ = state.storage.set_journal_fingerprint(None);
    fingerprint::forget();
}

fn fingerprint_done(app: &AppWindow, state: &mut AppState, outcome: Outcome) {
    match outcome {
        Outcome::Sealed(sealed_key) => {
            // The passcode may have been turned off in the meantime.
            let message = if !state.journal.has_passcode() {
                fingerprint::forget();
                String::new()
            } else {
                match state.storage.set_journal_fingerprint(Some(&sealed_key)) {
                    Ok(()) => "Fingerprint unlock is on.".to_string(),
                    Err(e) => format!("Could not turn on fingerprint unlock: {e}"),
                }
            };
            app.set_offer_fingerprint(false);
            app.set_lock_status(message.into());
        }
        Outcome::Opened(key) => {
            let opened = JournalKey::from_bytes(&zeroize::Zeroizing::new(key))
                .and_then(|key| state.journal.unlock(&state.storage, key));
            match opened {
                Ok(()) => app.set_unlock_status("".into()),
                Err(e) => app.set_unlock_status(sentence(&e).into()),
            }
            return push_all(app, state);
        }
        Outcome::Gone => {
            forget_fingerprint(state);
            app.set_offer_fingerprint(true);
            app.set_unlock_status(
                "The fingerprints on this phone have changed, so this once it takes your passcode."
                    .into(),
            );
        }
        Outcome::Failed(reason) => {
            app.set_unlock_status(reason.as_str().into());
            app.set_lock_status(reason.into());
        }
    }
    push_lock(app, state);
}

/// Called on every tick. True if the journal has just been locked.
pub(super) fn lock_if_expired(ctx: &Ctx) -> bool {
    let Ok(watch) = ctx.watch.try_borrow() else { return false };
    if !watch.expired(SystemTime::now()) {
        return false;
    }
    drop(watch);
    let (Some(app), Ok(mut state)) = (ctx.app.upgrade(), ctx.state.try_borrow_mut()) else {
        return false;
    };
    if !state.journal.has_passcode() || state.journal.is_locked() {
        return false;
    }
    lock_journal(&app, &mut state);
    state.journal.is_locked()
}

pub(super) fn wire(app: &AppWindow, ctx: &Ctx) {
    wire_journal(app, ctx);
    wire_settings(app, ctx);
    wire_absence(app, ctx);
}

fn wire_journal(app: &AppWindow, ctx: &Ctx) {
    app.on_journal_unlock({
        let ctx = ctx.clone();
        move |passcode| {
            let passcode = SecretString::from(passcode.to_string());
            ctx.run(|app, state| {
                let Some(lock) = state.journal.sealed_key().cloned() else { return };
                app.set_unlocking(true);
                app.set_unlock_status("Opening…".into());
                let ctx = ctx.clone();
                background::run(
                    move || Ok((lock.open(&passcode)?, lock)),
                    move |opened| {
                        ctx.run(|app, state| {
                            app.set_unlocking(false);
                            let opened = opened.and_then(|(key, lock)| {
                                // A restore may have put another journal here.
                                if state.journal.sealed_key() == Some(&lock) {
                                    state.journal.unlock(&state.storage, key)?;
                                }
                                Ok(())
                            });
                            match opened {
                                Ok(()) => {
                                    app.set_unlock_status("".into());
                                    push_all(app, state);
                                }
                                Err(e) => app.set_unlock_status(sentence(&e).into()),
                            }
                        });
                    },
                );
            });
        }
    });

    app.on_journal_lock_now({
        let ctx = ctx.clone();
        move || ctx.run(lock_journal)
    });

    app.on_journal_erase({
        let ctx = ctx.clone();
        move || {
            ctx.run(|app, _| {
                fingerprint::forget();
                app.set_unlock_status("".into());
            });
            rewrite(&ctx, "Erasing…", "", |storage| {
                storage.clear_journal()?;
                Ok(None)
            });
        }
    });

    app.on_journal_fingerprint_asked({
        let ctx = ctx.clone();
        move || ctx.run(|app, state| ask_fingerprint(app, state))
    });

    app.on_journal_shown({
        let ctx = ctx.clone();
        move || ctx.run(|app, state| ask_fingerprint(app, state))
    });

    app.on_journal_fingerprint_done({
        let ctx = ctx.clone();
        move || {
            if let Some(outcome) = fingerprint::take_outcome() {
                ctx.run(|app, state| fingerprint_done(app, state, outcome));
            }
        }
    });
}

fn wire_settings(app: &AppWindow, ctx: &Ctx) {
    app.on_lock_turn_on({
        let ctx = ctx.clone();
        move |passcode, repeated| match crypto::check_passcode(&passcode, &repeated) {
            Ok(passcode) => rewrite(
                &ctx,
                "Encrypting your journal…",
                "Your journal now has a passcode.",
                move |storage| Ok(Some(lock::turn_on(storage, &passcode)?)),
            ),
            Err(e) => ctx.run(|app, _| app.set_lock_status(e.to_string().into())),
        }
    });

    app.on_lock_change({
        let ctx = ctx.clone();
        move |current, passcode, repeated| match crypto::check_passcode(&passcode, &repeated) {
            Ok(passcode) => {
                let current = SecretString::from(current.to_string());
                rewrite(
                    &ctx,
                    "Changing your passcode…",
                    "Your passcode has been changed.",
                    move |storage| {
                        lock::change(storage, &current, &passcode)?;
                        Ok(None)
                    },
                );
            }
            Err(e) => ctx.run(|app, _| app.set_lock_status(e.to_string().into())),
        }
    });

    app.on_lock_turn_off({
        let ctx = ctx.clone();
        move |current| {
            let current = SecretString::from(current.to_string());
            rewrite(
                &ctx,
                "Decrypting your journal…",
                "Your journal no longer has a passcode.",
                move |storage| {
                    lock::turn_off(storage, &current)?;
                    fingerprint::forget();
                    Ok(None)
                },
            );
        }
    });

    app.on_fingerprint_toggled({
        let ctx = ctx.clone();
        move |on| {
            ctx.run(|app, state| {
                app.set_lock_status("".into());
                if !on {
                    forget_fingerprint(state);
                    return push_lock(app, state);
                }
                // Sealing the key takes having it.
                let Some(key) = state.journal.key() else {
                    app.set_lock_status("Open your journal with the passcode first.".into());
                    return;
                };
                if let Err(e) = fingerprint::seal(key.as_bytes()) {
                    app.set_lock_status(sentence(&e).into());
                }
            });
        }
    });
}

/// Notices when the user has left the app, or just left it lying around.
fn wire_absence(app: &AppWindow, ctx: &Ctx) {
    app.on_user_active({
        let ctx = ctx.clone();
        move || ctx.watch.borrow_mut().active(SystemTime::now())
    });

    // Android may close the app at any time once it is in the background.
    let was_open = Rc::new(Cell::new(false));
    app.on_app_paused({
        let ctx = ctx.clone();
        let was_open = was_open.clone();
        move || {
            ctx.run(|app, state| {
                journal::save(app, state);
                was_open.set(!state.journal.is_locked());
            });
            ctx.watch.borrow_mut().left(SystemTime::now());
        }
    });

    app.on_app_resumed({
        let ctx = ctx.clone();
        move || {
            lock_if_expired(&ctx);
            ctx.watch.borrow_mut().returned(SystemTime::now());
            ctx.run(|app, state| {
                // A fingerprint may have been added or removed meanwhile.
                push_lock(app, state);
                // Only if it was open when the user left: closing the
                // fingerprint window can count as coming back, and would
                // otherwise open it again at once.
                if was_open.take()
                    && state.journal.is_locked()
                    && app.get_active_tab() == JOURNAL_TAB
                {
                    ask_fingerprint(app, state);
                }
            });
        }
    });
}
