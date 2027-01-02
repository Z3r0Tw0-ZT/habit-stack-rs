//! Callbacks behind Settings → Data: making and restoring backups.
//!
//! The steps are `DataStep` in the markup. Turning a password into a key takes
//! about a second, so all file work happens on another thread.

use super::{background, fingerprint, journal, lock, plural, push_state, AppWindow, DataStep};
use crate::backup::{self, Backup};
use crate::storage::Storage;
use crate::view_model::AppState;
use age::secrecy::SecretString;
use chrono::Local;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// A file the user picked, waiting for a password or a confirmation.
struct Picked {
    path: PathBuf,
    password: SecretString,
}

/// On Android the activity copies the picked file into the app's own folder.
#[cfg(target_os = "android")]
impl Drop for Picked {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn show(app: &AppWindow, step: DataStep, status: impl Into<slint::SharedString>) {
    app.set_data_step(step);
    app.set_backup_status(status.into());
}

/// Shows the "open file" window without blocking the app.
#[cfg(not(target_os = "android"))]
async fn pick_restore_file(weak: slint::Weak<AppWindow>) {
    let mut dialog =
        rfd::AsyncFileDialog::new().add_filter("Habit Stack backup", &["age", "json"]);
    if let Ok(dir) = backup::default_dir() {
        dialog = dialog.set_directory(dir);
    }
    let Some(file) = dialog.pick_file().await else { return };
    let Some(app) = weak.upgrade() else { return };
    app.invoke_restore_file_picked(file.path().to_string_lossy().as_ref().into());
}

fn restore_prompt(backup: &Backup) -> String {
    let mut held = vec![
        plural(backup.habits.len() as u32, "habit"),
        plural(backup.entries.len() as u32, "check-in"),
    ];
    let kept = match &backup.journal {
        Some(journal) => {
            held.push(match journal.days.len() {
                1 => "1 journal entry".to_string(),
                n => format!("{n} journal entries"),
            });
            if journal.lock.is_some() {
                "Everything now in the app will be erased. To open the journal you will \
                 need the passcode it had when the backup was made."
            } else {
                "Everything now in the app will be erased."
            }
        }
        None => {
            "Your current habits and settings will be erased. This older backup has no \
             journal or pet, so yours stay as they are."
        }
    };
    let last = held.pop().unwrap_or_default();
    format!(
        "Replace what is in the app with the backup from {}? It has {} and {last}. \
         {kept} This can't be undone.",
        backup.created_at.format("%-d %b %Y, %H:%M"),
        held.join(", "),
    )
}

pub(super) fn wire(app: &AppWindow, shared: &Rc<RefCell<AppState>>) {
    wire_backup(app, shared);
    wire_restore(app, shared);
}

fn wire_backup(app: &AppWindow, shared: &Rc<RefCell<AppState>>) {
    app.on_backup_requested({
        let weak = app.as_weak();
        let shared = shared.clone();
        move |password, repeated| {
            let Some(app) = weak.upgrade() else { return };
            let password = match backup::check_password(&password, &repeated) {
                Ok(password) => password,
                Err(e) => return app.set_backup_status(e.to_string().into()),
            };

            let now = Local::now().naive_local();
            let name = backup::file_name(now);
            let db = shared.borrow().storage.path().to_path_buf();
            #[cfg(not(target_os = "android"))]
            let target = backup::default_dir().map(|dir| dir.join(&name));
            #[cfg(target_os = "android")]
            let target = crate::android_jni::backup_temp_file();
            let target = match target {
                Ok(target) => target,
                Err(e) => return show(&app, DataStep::Idle, format!("Backup failed: {e}")),
            };

            // Includes whatever was typed in the last second.
            journal::save(&app, &mut shared.borrow_mut());
            show(&app, DataStep::Busy, "Encrypting your backup…");
            let weak = weak.clone();
            background::run(
                move || {
                    backup::write_encrypted(&Storage::new(&db)?, &target, password, now)?;
                    Ok(target)
                },
                move |written| {
                    let Some(app) = weak.upgrade() else { return };
                    // The activity asks where to save, copies the finished
                    // file there, and reports the result itself.
                    #[cfg(target_os = "android")]
                    let written = written.and_then(|_| crate::android_jni::open_backup_picker(&name));
                    let status = match written {
                        #[cfg(not(target_os = "android"))]
                        Ok(path) => format!("Saved to {}", path.display()),
                        #[cfg(target_os = "android")]
                        Ok(()) => String::new(),
                        Err(e) => format!("Backup failed: {e}"),
                    };
                    show(&app, DataStep::Idle, status);
                },
            );
        }
    });
}

fn wire_restore(app: &AppWindow, shared: &Rc<RefCell<AppState>>) {
    let picked = Rc::new(RefCell::new(None::<Picked>));

    app.on_restore_requested({
        let weak = app.as_weak();
        move || {
            let Some(app) = weak.upgrade() else { return };
            app.set_backup_status("".into());
            // Both end in `restore_file_picked`.
            #[cfg(target_os = "android")]
            let opened = crate::android_jni::open_restore_picker();
            #[cfg(not(target_os = "android"))]
            let opened = slint::spawn_local(pick_restore_file(weak.clone()));
            if let Err(e) = opened {
                app.set_backup_status(format!("Restore failed: {e}").into());
            }
        }
    });

    // Reads the picked file, then asks whether to go ahead.
    let check = {
        let weak = app.as_weak();
        let picked = picked.clone();
        move |password: SecretString, on_error: DataStep| {
            let Some(app) = weak.upgrade() else { return };
            let Some(path) = picked.borrow_mut().as_mut().map(|picked| {
                picked.password = password.clone();
                picked.path.clone()
            }) else {
                return;
            };
            show(&app, DataStep::Busy, "Opening the backup…");
            let weak = weak.clone();
            let picked = picked.clone();
            background::run(
                move || backup::read(&path, &password),
                move |backup| {
                    let Some(app) = weak.upgrade() else { return };
                    match backup {
                        Ok(backup) => {
                            app.set_restore_prompt(restore_prompt(&backup).into());
                            show(&app, DataStep::Confirm, "");
                        }
                        Err(e) => {
                            show(&app, on_error, format!("Restore failed: {e}"));
                            if on_error == DataStep::Idle {
                                picked.borrow_mut().take();
                            }
                        }
                    }
                },
            );
        }
    };

    app.on_restore_file_picked({
        let weak = app.as_weak();
        let picked = picked.clone();
        let check = check.clone();
        move |path| {
            let Some(app) = weak.upgrade() else { return };
            let path = PathBuf::from(path.as_str());
            let encrypted = backup::is_encrypted(&path);
            *picked.borrow_mut() = Some(Picked {
                path,
                password: SecretString::default(),
            });
            match encrypted {
                Ok(true) => show(&app, DataStep::Password, ""),
                Ok(false) => check(SecretString::default(), DataStep::Idle),
                Err(e) => {
                    picked.borrow_mut().take();
                    show(&app, DataStep::Idle, format!("Restore failed: {e}"));
                }
            }
        }
    });

    // A wrong password goes back to the question rather than to the start.
    app.on_restore_password_entered(move |password| {
        check(
            SecretString::from(password.to_string()),
            DataStep::Password,
        );
    });

    app.on_restore_answered({
        let weak = app.as_weak();
        let shared = shared.clone();
        move |confirmed| {
            let Some(app) = weak.upgrade() else { return };
            app.set_restore_prompt("".into());
            let Some(file) = picked.borrow_mut().take() else { return };
            if !confirmed {
                return show(&app, DataStep::Idle, "");
            }

            let db = {
                let mut state = shared.borrow_mut();
                journal::save(&app, &mut state);
                // Otherwise the autosave could write into the restored one.
                state.journal.freeze();
                state.storage.path().to_path_buf()
            };
            show(&app, DataStep::Busy, "Restoring…");
            let weak = weak.clone();
            let shared = shared.clone();
            background::run(
                move || backup::restore(&Storage::new(&db)?, &file.path, &file.password),
                move |restored| {
                    let Some(app) = weak.upgrade() else { return };
                    let mut state = shared.borrow_mut();
                    let status = match restored.and_then(|()| state.reload()) {
                        Ok(()) => "Backup restored".to_string(),
                        Err(e) => {
                            let _ = state.reload_journal(None);
                            format!("Restore failed: {e}")
                        }
                    };
                    // What the phone sealed went with the journal it was for.
                    if matches!(state.storage.journal_fingerprint(), Ok(None)) {
                        fingerprint::forget();
                    }
                    push_state(&app, &state);
                    lock::push_all(&app, &state);
                    show(&app, DataStep::Idle, status);
                },
            );
        }
    });
}
