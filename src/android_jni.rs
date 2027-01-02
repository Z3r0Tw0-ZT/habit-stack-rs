//! JNI surface for the Android reminder receiver, and for what only the activity
//! can do: file and photo screens, and fingerprints.
//!
//! The receiver is a thin Java shim that asks these functions what is due and
//! when to wake next; the decisions stay in `crate::reminders`, where they are
//! unit-tested, rather than being reimplemented against the Android APIs.
//!
//! Calls go Java -> Rust, except for the functions that use `with_activity`.
//! Those ask for something, and the answer arrives later as a call from Java.

use crate::app::fingerprint::Outcome;
use crate::reminders;
use crate::storage::Storage;
use chrono::Local;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::sys::{jlong, jstring};
use jni::{JNIEnv, JavaVM};
use slint::android::AndroidApp;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

static APP: OnceLock<AndroidApp> = OnceLock::new();

/// Called once from `android_main`, before the UI starts.
pub fn set_app(app: AndroidApp) {
    let _ = APP.set(app);
}

/// Runs one Java call against the activity.
fn with_activity<T>(
    call: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>,
) -> anyhow::Result<T> {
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

/// Where a finished backup waits while the user picks a place for it. The
/// activity knows it by the same name, which has to survive Android closing and
/// reopening the app behind the file screen. It is encrypted before it gets
/// here, so a forgotten one gives nothing away.
pub fn backup_temp_file() -> anyhow::Result<PathBuf> {
    APP.get()
        .and_then(|app| app.internal_data_path())
        .map(|dir| dir.join("backup.tmp"))
        .ok_or_else(|| anyhow::anyhow!("the app is not ready"))
}

/// Asks the activity to show the system's "save as" screen. The activity then
/// moves `backup_temp_file` to the chosen place.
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
/// then passes a copy of the file to `nativeRestoreFilePicked`.
pub fn open_restore_picker() -> anyhow::Result<()> {
    with_activity(|env, activity| {
        env.call_method(activity, "openRestorePicker", "()V", &[])?;
        Ok(())
    })
}

/// Asks the activity to show the system's photo screen. The activity then
/// passes the picture to `nativePhotoPicked`.
pub fn open_photo_picker() -> anyhow::Result<()> {
    with_activity(|env, activity| {
        env.call_method(activity, "openPhotoPicker", "()V", &[])?;
        Ok(())
    })
}

/// The last picked photo, until the UI takes it. Kept out of the file system,
/// where it would be readable even with a passcode on the journal.
static PICKED_PHOTO: Mutex<Option<Vec<u8>>> = Mutex::new(None);

pub fn take_picked_photo() -> Option<Vec<u8>> {
    PICKED_PHOTO
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

/// Keeps the app's contents out of the recent apps list, and screenshots.
pub fn hide_from_recents(hide: bool) {
    // Best effort: there is nothing the user could do about a failure.
    let _ = with_activity(|env, activity| {
        env.call_method(activity, "hideFromRecents", "(Z)V", &[hide.into()])?;
        Ok(())
    });
}

pub fn fingerprint_available() -> bool {
    with_activity(|env, activity| {
        env.call_method(activity, "isFingerprintAvailable", "()Z", &[])?
            .z()
    })
    .unwrap_or(false)
}

/// Asks for a fingerprint and has the phone seal the journal's key.
pub fn fingerprint_seal(key: &[u8]) -> anyhow::Result<()> {
    call_with_bytes("sealWithFingerprint", key)
}

/// Asks for a fingerprint and has the phone open what it sealed.
pub fn fingerprint_open(sealed_key: &[u8]) -> anyhow::Result<()> {
    call_with_bytes("openWithFingerprint", sealed_key)
}

fn call_with_bytes(method: &str, bytes: &[u8]) -> anyhow::Result<()> {
    with_activity(|env, activity| {
        let bytes = env.byte_array_from_slice(bytes)?;
        env.call_method(activity, method, "([B)V", &[(&bytes).into()])?;
        Ok(())
    })
}

/// Deletes the phone's own key, once nothing sealed with it is left.
pub fn fingerprint_forget() {
    let _ = with_activity(|env, activity| {
        env.call_method(activity, "forgetFingerprint", "()V", &[])?;
        Ok(())
    });
}

/// The last answer from the fingerprint window, until the UI takes it.
static FINGERPRINT: Mutex<Option<Outcome>> = Mutex::new(None);

pub fn take_fingerprint_outcome() -> Option<Outcome> {
    FINGERPRINT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

fn deliver(outcome: Outcome) {
    *FINGERPRINT.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
    if let Some(weak) = crate::app::WINDOW.get() {
        let _ = weak.upgrade_in_event_loop(|app| app.invoke_journal_fingerprint_done());
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeFingerprintSealed<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    sealed_key: JByteArray<'local>,
) {
    if let Ok(sealed_key) = env.convert_byte_array(&sealed_key) {
        deliver(Outcome::Sealed(sealed_key));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeFingerprintOpened<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    key: JByteArray<'local>,
) {
    if let Ok(key) = env.convert_byte_array(&key) {
        deliver(Outcome::Opened(key));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeFingerprintGone<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    deliver(Outcome::Gone);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeFingerprintFailed<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    reason: JString<'local>,
) {
    let reason = env.get_string(&reason).map(String::from).unwrap_or_default();
    deliver(Outcome::Failed(reason));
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

/// Hands the UI a copy of a picked backup file, which it checks before asking
/// the user to confirm. The UI deletes the copy when it is done with it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeRestoreFilePicked<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) {
    let Ok(path) = env.get_string(&path) else { return };
    let path: String = path.into();
    if let Some(weak) = crate::app::WINDOW.get() {
        let _ = weak.upgrade_in_event_loop(move |app| {
            app.invoke_restore_file_picked(path.into());
        });
    }
}

/// Hands the UI a photo picked for the journal.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativePhotoPicked<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    photo: JByteArray<'local>,
) {
    let Ok(photo) = env.convert_byte_array(&photo) else { return };
    *PICKED_PHOTO.lock().unwrap_or_else(PoisonError::into_inner) = Some(photo);
    if let Some(weak) = crate::app::WINDOW.get() {
        let _ = weak.upgrade_in_event_loop(|app| app.invoke_journal_photo_picked());
    }
}

/// The app is leaving the screen, so anything unsaved has to be written now.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativePaused<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    if let Some(weak) = crate::app::WINDOW.get() {
        let _ = weak.upgrade_in_event_loop(|app| app.invoke_app_paused());
    }
}

/// The app is back on screen.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_habitstack_Reminders_nativeResumed<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    if let Some(weak) = crate::app::WINDOW.get() {
        let _ = weak.upgrade_in_event_loop(|app| app.invoke_app_resumed());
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
