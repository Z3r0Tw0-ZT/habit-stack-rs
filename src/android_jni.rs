//! JNI surface for the Android reminder receiver and backups.
//!
//! The receiver is a thin Java shim that asks these functions what is due and
//! when to wake next; the decisions stay in `crate::reminders`, where they are
//! unit-tested, rather than being reimplemented against the Android APIs.
//!
//! Calls go Java -> Rust, except the two `open_*_picker` functions: only the
//! activity can open the system's file screens.

use crate::reminders;
use crate::storage::Storage;
use chrono::Local;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jlong, jstring};
use jni::{JNIEnv, JavaVM};
use slint::android::AndroidApp;
use std::path::PathBuf;
use std::sync::OnceLock;

static APP: OnceLock<AndroidApp> = OnceLock::new();

/// Called once from `android_main`, before the UI starts.
pub fn set_app(app: AndroidApp) {
    let _ = APP.set(app);
}

/// Runs one Java call against the activity.
fn with_activity(
    call: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<()>,
) -> anyhow::Result<()> {
    let app = APP
        .get()
        .ok_or_else(|| anyhow::anyhow!("the app is not ready"))?;
    // SAFETY: both pointers come from android-activity, which keeps the VM and
    // its global reference to the activity alive for as long as `app` exists.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let mut env = vm.attach_current_thread()?;
    let result = call(&mut env, &activity);
    if result.is_err() {
        // A Java exception left pending would crash the next JNI call.
        let _ = env.exception_clear();
    }
    Ok(result?)
}

/// Asks the activity to show the system's "save as" screen. The activity then
/// fetches the contents through `nativeBackupJson` and writes the file.
pub fn open_backup_picker(file_name: &str) -> anyhow::Result<()> {
    with_activity(|env, activity| {
        let name = env.new_string(file_name)?;
        env.call_method(
            activity,
            "openBackupPicker",
            "(Ljava/lang/String;)V",
            &[(&name).into()],
        )?;
        Ok(())
    })
}

/// Asks the activity to show the system's "open file" screen. The activity
/// then passes the file's text to `nativeRestoreFileLoaded`.
pub fn open_restore_picker() -> anyhow::Result<()> {
    with_activity(|env, activity| {
        env.call_method(activity, "openRestorePicker", "()V", &[])?;
        Ok(())
    })
}

fn db_path(env: &mut JNIEnv, files_dir: &JString) -> Option<PathBuf> {
    let dir: String = env.get_string(files_dir).ok()?.into();
    Some(PathBuf::from(dir).join("habits.db"))
}

/// JSON array of `{id, name, emoji, at}` for everything due and not yet
/// announced.
/// Returns `[]` on any failure: a broken reminder must not crash the receiver.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeDueNow<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    files_dir: JString<'local>,
) -> jstring {
    let payload = (|| {
        let path = db_path(&mut env, &files_dir)?;
        let storage = Storage::new(&path).ok()?;
        let due = reminders::scan(&storage, Local::now().naive_local()).ok()?;
        let items: Vec<serde_json::Value> = due
            .iter()
            .map(|d| {
                serde_json::json!({
                    "id": d.habit_id.to_string(),
                    "name": d.habit_name,
                    "emoji": d.emoji,
                    "at": d.at.format("%H:%M").to_string(),
                })
            })
            .collect();
        Some(serde_json::Value::Array(items).to_string())
    })()
    .unwrap_or_else(|| "[]".to_string());

    env.new_string(payload)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// The whole backup file as text, or null when the data cannot be read.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeBackupJson<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    files_dir: JString<'local>,
) -> jstring {
    (|| {
        let path = db_path(&mut env, &files_dir)?;
        let storage = Storage::new(&path).ok()?;
        let json = crate::backup::to_json(&storage, Local::now().naive_local()).ok()?;
        env.new_string(json).ok().map(|s| s.into_raw())
    })()
    .unwrap_or(std::ptr::null_mut())
}

/// Hands the text of a picked backup file to the UI, which checks it and asks
/// the user to confirm.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeRestoreFileLoaded<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    text: JString<'local>,
) {
    let Ok(text) = env.get_string(&text) else { return };
    let text: String = text.into();
    if let Some(weak) = crate::app::WINDOW.get() {
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.invoke_restore_file_loaded(text.into());
        });
    }
}

/// Marks a reminder announced so it cannot fire twice in one day.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeMarkFired<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    files_dir: JString<'local>,
    habit_id: JString<'local>,
) {
    let _ = (|| {
        let path = db_path(&mut env, &files_dir)?;
        let id: String = env.get_string(&habit_id).ok()?.into();
        let id = uuid::Uuid::parse_str(&id).ok()?;
        let storage = Storage::new(&path).ok()?;
        storage
            .mark_reminder_fired(id, Local::now().date_naive())
            .ok()
    })();
}

/// Epoch millis of the next reminder, or 0 when none is scheduled.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeNextAlarmMillis<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    files_dir: JString<'local>,
) -> jlong {
    (|| {
        let path = db_path(&mut env, &files_dir)?;
        let storage = Storage::new(&path).ok()?;
        let list = storage.list_reminders().ok()?;
        let next = reminders::next_fire_after(&list, Local::now().naive_local())?;
        // Interpret the naive local time in the device's zone.
        let local = next.and_local_timezone(Local).earliest()?;
        Some(local.timestamp_millis())
    })()
    .unwrap_or(0)
}

/// Receives window insets in logical pixels from the activity. Slint 1.15 has
/// no inset API, so without this the header draws under the status bar on the
/// edge-to-edge enforcement that Android 15+ applies.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeSetInsets<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    top: f32,
    bottom: f32,
) {
    if let Some(weak) = crate::app::WINDOW.get() {
        // Hops to the UI thread; `upgrade()` would fail off it.
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.set_top_inset(top);
            app.set_bottom_inset(bottom);
        });
    }
}
