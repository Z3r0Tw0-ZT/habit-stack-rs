//! Writes everything the app stores to a single file the user can keep, and
//! reads such a file back.
//!
//! A backup is a `tar` archive holding `data.json` and then the journal's
//! photos, encrypted with the user's password in the `age` format. Both are open
//! standards, so the file can be opened without this app:
//! `age -d <backup> | tar x`.
//!
//! Version 1 backups were the bare JSON, unencrypted. They can still be
//! restored but are no longer written.

use crate::crypto::Lock;
use crate::journal::Entry;
use crate::model::{Habit, HabitEntry, HabitStatus, Reminder, ScheduleKind};
use crate::pet::{self, Event, EventKind, Identity};
use crate::photos;
use crate::storage::{Storage, TIME_FORMAT};
use age::secrecy::SecretString;
use age::{DecryptError, Decryptor, Encryptor};
use anyhow::{anyhow, bail, Context};
use base64::prelude::{Engine, BASE64_STANDARD};
use chrono::{Datelike, NaiveDate, NaiveDateTime};
use serde_json::{json, Value};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Raise this when the layout of `data.json` changes, so a reader can tell
/// which layout it was given.
const FORMAT_VERSION: u64 = 2;

pub const MIN_PASSWORD_CHARS: usize = 8;

/// scrypt cost, as a power of two: 17 needs 128 MB and about a second on a
/// phone. Fixed rather than tuned to this device, so a backup made on a fast
/// computer still opens on a slow phone.
const WORK_FACTOR: u8 = 17;

/// A crafted file could ask for far more memory than the device has.
const MAX_WORK_FACTOR: u8 = 18;

/// What every encrypted backup starts with.
const ENCRYPTED_MAGIC: &[u8] = b"age-encryption.org/";

const DATA_FILE: &str = "data.json";

/// Far above any real backup; stops a wrongly picked video filling memory.
const MAX_DATA_BYTES: u64 = 50 * 1024 * 1024;
const MAX_PHOTO_BYTES: u64 = 20 * 1024 * 1024;

const NOT_A_BACKUP: &str = "this is not a Habit Stack backup";
const DAMAGED: &str = "the file is damaged or incomplete";

/// The contents of `data.json`, read and fully checked.
#[derive(Debug, Clone)]
pub struct Backup {
    pub created_at: NaiveDateTime,
    pub habits: Vec<Habit>,
    pub entries: Vec<HabitEntry>,
    pub reminders: Vec<Reminder>,
    pub settings: Vec<(String, String)>,
    /// `None` in backups from before there was a journal.
    pub journal: Option<JournalCopy>,
    /// `None` in backups from before there was a pet.
    pub pet: Option<PetCopy>,
}

/// The journal exactly as it is stored. With a passcode on it, that means
/// encrypted: a backup neither needs the passcode nor gets around it.
#[derive(Debug, Clone)]
pub struct JournalCopy {
    pub lock: Option<Lock>,
    pub days: Vec<JournalDay>,
}

#[derive(Debug, Clone)]
pub struct PetCopy {
    pub identity: Identity,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone)]
pub struct JournalDay {
    pub date: NaiveDate,
    pub payload: Vec<u8>,
    pub photos: Vec<Uuid>,
}

/// Every habit (archived ones too) with its check-ins and reminder, the app
/// settings, the journal, and the pet.
pub fn to_json(storage: &Storage, now: NaiveDateTime) -> anyhow::Result<String> {
    // Dates are compared as text in SQL, so stay within four-digit years.
    let first = NaiveDate::from_ymd_opt(0, 1, 1).unwrap_or_default();
    let last = NaiveDate::from_ymd_opt(9999, 12, 31).unwrap_or_default();
    let reminders = storage.list_reminders()?;

    let mut habits = Vec::new();
    for habit in storage.list_habits(true)? {
        let entries: Vec<Value> = storage
            .entries_for_period(&[habit.id], first, last)?
            .iter()
            .map(|e| {
                json!({
                    "id": e.id.to_string(),
                    "date": e.date.to_string(),
                    "status": e.status.as_str(),
                    "note": e.note,
                })
            })
            .collect();
        let reminder = reminders.iter().find(|r| r.habit_id == habit.id).map(|r| {
            json!({
                "time": r.time_string(),
                "days": r.days,
                "kind": r.kind.as_str(),
                "interval_days": r.interval_days,
                "day_of_month": r.day_of_month,
                "start_date": r.start_date.to_string(),
                "enabled": r.enabled,
                "last_fired": r.last_fired.map(|d| d.to_string()),
            })
        });
        habits.push(json!({
            "id": habit.id.to_string(),
            "name": habit.name,
            "color": habit.color,
            "emoji": habit.emoji,
            "created_at": habit.created_at.to_string(),
            "archived": habit.archived,
            "entries": entries,
            "reminder": reminder,
        }));
    }

    let settings: serde_json::Map<String, Value> = storage
        .list_settings()?
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect();

    let lock = storage.journal_lock()?;
    let photos = storage.photo_ids()?;
    let journal = storage
        .journal_rows()?
        .iter()
        .map(|(date, payload)| {
            let mut item = match lock {
                Some(_) => json!({ "sealed": BASE64_STANDARD.encode(payload) }),
                None => Entry::from_payload(*date, payload)?.to_json(),
            };
            item["date"] = date.to_string().into();
            item["photos"] = photos
                .iter()
                .filter(|(_, taken)| taken == date)
                .map(|(id, _)| id.to_string())
                .collect();
            Ok(item)
        })
        .collect::<anyhow::Result<Vec<Value>>>()?;
    // Fingerprint unlock is left out: it only ever works on this device.
    let lock = lock.map(|lock| {
        json!({
            "salt": BASE64_STANDARD.encode(lock.salt),
            "work_factor": lock.work_factor,
            "sealed_key": BASE64_STANDARD.encode(lock.sealed_key),
        })
    });

    let pet = match storage.pet()? {
        Some(pet) => {
            let events: Vec<Value> = storage
                .pet_events()?
                .iter()
                .map(|e| {
                    json!({
                        "date": e.date.to_string(),
                        "kind": e.kind.as_str(),
                        "ref": e.reference,
                        "xp": e.xp,
                        "started_at": e.started_at.map(|at| at.format(TIME_FORMAT).to_string()),
                    })
                })
                .collect();
            json!({
                "name": pet.name,
                "color_index": pet.color_index,
                "adopted_on": pet.adopted_on.to_string(),
                "events": events,
            })
        }
        None => Value::Null,
    };

    Ok(serde_json::to_string_pretty(&json!({
        "format_version": FORMAT_VERSION,
        "created_at": now.format(TIME_FORMAT).to_string(),
        "habits": habits,
        "settings": settings,
        "journal": { "lock": lock, "entries": journal },
        "pet": pet,
    }))?)
}

/// The time is part of the name so a new backup never replaces an older one.
pub fn file_name(now: NaiveDateTime) -> String {
    format!("habit-stack-backup-{}.tar.age", now.format("%Y-%m-%d-%H%M%S"))
}

/// Checks a new password before it is used. The text is ready to show.
pub fn check_password(password: &str, repeated: &str) -> anyhow::Result<SecretString> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        bail!("Use at least {MIN_PASSWORD_CHARS} characters.");
    }
    if password != repeated {
        bail!("The two passwords are different.");
    }
    Ok(SecretString::from(password.to_string()))
}

/// Writes an encrypted backup to `path`. Nothing is left there on failure.
pub fn write_encrypted(
    storage: &Storage,
    path: &Path,
    password: SecretString,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut partial = path.as_os_str().to_owned();
    partial.push(".part");
    let partial = PathBuf::from(partial);

    let written = write_archive(storage, &partial, password, now)
        .and_then(|()| Ok(std::fs::rename(&partial, path)?));
    if written.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    written
}

fn write_archive(
    storage: &Storage,
    path: &Path,
    password: SecretString,
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let mut recipient = age::scrypt::Recipient::new(password);
    recipient.set_work_factor(WORK_FACTOR);
    let encryptor = Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))?;
    let output = encryptor.wrap_output(BufWriter::new(File::create(path)?))?;
    let mut archive = tar::Builder::new(output);

    // One consistent view, even if a reminder fires in the meantime.
    storage.in_transaction(|| {
        let json = to_json(storage, now)?;
        append(&mut archive, DATA_FILE, json.as_bytes(), now)?;
        // One at a time: together they could be more than fits in memory.
        for (id, _) in storage.photo_ids()? {
            append(&mut archive, &photo_name(id), &storage.photo(id)?, now)?;
        }
        Ok(())
    })?;

    // `finish` marks the end of the encrypted data; without it the file would
    // read as cut off.
    let file = archive.into_inner()?.finish()?;
    file.into_inner()
        .map_err(|e| e.into_error())?
        .sync_all()?;
    Ok(())
}

fn photo_name(id: Uuid) -> String {
    format!("photos/{id}")
}

fn append(
    archive: &mut tar::Builder<impl Write>,
    name: &str,
    contents: &[u8],
    now: NaiveDateTime,
) -> anyhow::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(contents.len() as u64);
    header.set_mode(0o600);
    header.set_mtime(now.and_utc().timestamp().max(0) as u64);
    archive.append_data(&mut header, name, contents)?;
    Ok(())
}

/// The user's Downloads folder, or their home folder when there is none.
#[cfg(not(target_os = "android"))]
pub fn default_dir() -> anyhow::Result<PathBuf> {
    let dirs = directories::UserDirs::new()
        .ok_or_else(|| anyhow::anyhow!("Could not find the home folder"))?;
    Ok(dirs
        .download_dir()
        .unwrap_or_else(|| dirs.home_dir())
        .to_path_buf())
}

/// Whether the file needs a password. Says nothing about whether it is valid.
pub fn is_encrypted(path: &Path) -> anyhow::Result<bool> {
    let mut start = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take(ENCRYPTED_MAGIC.len() as u64)
                .read_to_end(&mut start)
        })
        .context("could not read the file")?;
    Ok(start == ENCRYPTED_MAGIC)
}

/// Reads and checks `data.json`, to tell the user what the backup holds.
/// `password` is ignored for an unencrypted version 1 file.
pub fn read(path: &Path, password: &SecretString) -> anyhow::Result<Backup> {
    if !is_encrypted(path)? {
        return read_plain(path);
    }
    let mut archive = open_archive(path, password)?;
    let mut items = archive.entries().context(DAMAGED)?;
    read_data_item(&mut items)
}

/// Replaces everything stored with the contents of the file. The file is read
/// to its end before anything becomes permanent, so a damaged or cut-off one
/// leaves the current data as it was.
pub fn restore(storage: &Storage, path: &Path, password: &SecretString) -> anyhow::Result<()> {
    if !is_encrypted(path)? {
        return storage.replace_all(&read_plain(path)?);
    }
    let mut archive = open_archive(path, password)?;
    storage.in_transaction(|| {
        {
            let mut items = archive.entries().context(DAMAGED)?;
            let backup = read_data_item(&mut items)?;
            storage.replace_all(&backup)?;
            // The photos follow in the order `data.json` names them.
            for day in backup.journal.iter().flat_map(|journal| &journal.days) {
                for id in &day.photos {
                    let photo = read_item(&mut items, &photo_name(*id), MAX_PHOTO_BYTES)?;
                    storage.add_photo(*id, day.date, &photo)?;
                }
            }
            if items.next().is_some() {
                bail!(DAMAGED);
            }
        }
        // The archive ends before the encrypted data does, and only reaching
        // the very end proves that nothing was cut off.
        std::io::copy(&mut archive.into_inner(), &mut std::io::sink()).context(DAMAGED)?;
        Ok(())
    })
}

fn open_archive(path: &Path, password: &SecretString) -> anyhow::Result<tar::Archive<impl Read>> {
    let file = BufReader::new(File::open(path).context("could not read the file")?);
    let mut identity = age::scrypt::Identity::new(password.clone());
    identity.set_max_work_factor(MAX_WORK_FACTOR);
    let reader = Decryptor::new_buffered(file)
        .and_then(|d| d.decrypt(std::iter::once(&identity as &dyn age::Identity)))
        .map_err(|e| match e {
            DecryptError::DecryptionFailed
            | DecryptError::KeyDecryptionFailed
            | DecryptError::NoMatchingKeys => anyhow!("wrong password"),
            DecryptError::ExcessiveWork { .. } => anyhow!(NOT_A_BACKUP),
            _ => anyhow!(DAMAGED),
        })?;
    Ok(tar::Archive::new(reader))
}

fn read_data_item<R: Read>(items: &mut tar::Entries<R>) -> anyhow::Result<Backup> {
    let text = read_item(items, DATA_FILE, MAX_DATA_BYTES)?;
    parse(std::str::from_utf8(&text).map_err(|_| anyhow!(DAMAGED))?)
}

/// Reads the next item, which has to be the one called `name`.
fn read_item<R: Read>(
    items: &mut tar::Entries<R>,
    name: &str,
    limit: u64,
) -> anyhow::Result<Vec<u8>> {
    let item = items
        .next()
        .ok_or_else(|| anyhow!(DAMAGED))?
        .context(DAMAGED)?;
    if item.path().context(DAMAGED)?.as_os_str() != name {
        bail!(DAMAGED);
    }
    read_limited(item, limit)
}

fn read_limited(source: impl Read, limit: u64) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .context(DAMAGED)?;
    if bytes.len() as u64 > limit {
        bail!("the file is too large to be a backup");
    }
    Ok(bytes)
}

fn read_plain(path: &Path) -> anyhow::Result<Backup> {
    let file = File::open(path).context("could not read the file")?;
    let text = read_limited(file, MAX_DATA_BYTES)?;
    parse(std::str::from_utf8(&text).map_err(|_| anyhow!(NOT_A_BACKUP))?)
}

/// Checks every value before anything is stored. A bad row in the database
/// would stop the app from starting, so one bad value rejects the whole file.
pub fn parse(text: &str) -> anyhow::Result<Backup> {
    let root: Value = serde_json::from_str(text).map_err(|_| anyhow!(NOT_A_BACKUP))?;
    let version = root["format_version"]
        .as_u64()
        .ok_or_else(|| anyhow!(NOT_A_BACKUP))?;
    if version > FORMAT_VERSION {
        bail!("this backup was made by a newer version of the app");
    }

    let mut backup = Backup {
        created_at: time_of(&root, "created_at")?,
        habits: Vec::new(),
        entries: Vec::new(),
        reminders: Vec::new(),
        settings: Vec::new(),
        journal: None,
        pet: None,
    };

    for item in list_of(&root, "habits")? {
        let habit = Habit {
            id: id_of(item)?,
            name: text_of(item, "name")?.to_string(),
            color: optional_text(item, "color")?,
            emoji: optional_text(item, "emoji")?,
            created_at: date_of(item, "created_at")?,
            archived: bool_of(item, "archived")?,
        };
        for entry in list_of(item, "entries")? {
            backup.entries.push(HabitEntry {
                id: id_of(entry)?,
                habit_id: habit.id,
                date: date_of(entry, "date")?,
                status: HabitStatus::from_str(text_of(entry, "status")?)
                    .ok_or_else(|| anyhow!("bad status"))?,
                note: optional_text(entry, "note")?,
            });
        }
        if !item["reminder"].is_null() {
            backup
                .reminders
                .push(parse_reminder(habit.id, &item["reminder"])?);
        }
        backup.habits.push(habit);
    }

    let settings = root["settings"]
        .as_object()
        .ok_or_else(|| anyhow!("bad settings"))?;
    for (key, value) in settings {
        let value = value.as_str().ok_or_else(|| anyhow!("bad settings"))?;
        backup.settings.push((key.clone(), value.to_string()));
    }

    if version >= 2 {
        backup.journal = Some(parse_journal(&root["journal"])?);
        if !root["pet"].is_null() {
            backup.pet = Some(parse_pet(&root["pet"])?);
        }
    }
    Ok(backup)
}

fn parse_journal(journal: &Value) -> anyhow::Result<JournalCopy> {
    let lock = match &journal["lock"] {
        Value::Null => None,
        item => {
            let lock = Lock {
                salt: bytes_of(item, "salt")?,
                work_factor: number_of(item, "work_factor", 1, u8::MAX.into())? as u8,
                sealed_key: bytes_of(item, "sealed_key")?,
            };
            lock.check()?;
            Some(lock)
        }
    };
    let days = list_of(journal, "entries")?
        .iter()
        .map(|item| {
            let date = date_of(item, "date")?;
            Ok(JournalDay {
                date,
                payload: match lock {
                    Some(_) => bytes_of(item, "sealed")?,
                    None => Entry::from_json(date, item)?.to_payload(),
                },
                photos: photos_of(item)?,
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(JournalCopy { lock, days })
}

fn parse_pet(pet: &Value) -> anyhow::Result<PetCopy> {
    let events = list_of(pet, "events")?
        .iter()
        .map(|item| {
            let kind =
                EventKind::parse(text_of(item, "kind")?).ok_or_else(|| anyhow!("bad kind"))?;
            Ok(Event {
                date: date_of(item, "date")?,
                kind,
                reference: text_of(item, "ref")?.to_string(),
                xp: number_of(item, "xp", 0, 1000)?,
                started_at: match kind {
                    EventKind::Trip => Some(time_of(item, "started_at")?),
                    _ => None,
                },
            })
        })
        .collect::<anyhow::Result<_>>()?;
    Ok(PetCopy {
        identity: Identity {
            name: pet::checked_name(text_of(pet, "name")?).map_err(|_| anyhow!("bad name"))?,
            color_index: number_of(pet, "color_index", 0, u8::MAX.into())? as u8,
            adopted_on: date_of(pet, "adopted_on")?,
        },
        events,
    })
}

fn parse_reminder(habit_id: Uuid, item: &Value) -> anyhow::Result<Reminder> {
    let (hour, minute) =
        Reminder::parse_time(text_of(item, "time")?).ok_or_else(|| anyhow!("bad time"))?;
    Ok(Reminder {
        habit_id,
        hour,
        minute,
        days: number_of(item, "days", 1, 127)? as u8,
        kind: ScheduleKind::parse(text_of(item, "kind")?).ok_or_else(|| anyhow!("bad kind"))?,
        interval_days: number_of(item, "interval_days", 1, 365)?,
        day_of_month: number_of(item, "day_of_month", 1, 31)?,
        start_date: date_of(item, "start_date")?,
        enabled: bool_of(item, "enabled")?,
        last_fired: if item["last_fired"].is_null() {
            None
        } else {
            Some(date_of(item, "last_fired")?)
        },
    })
}

fn photos_of(item: &Value) -> anyhow::Result<Vec<Uuid>> {
    let list = list_of(item, "photos")?;
    if list.len() > photos::MAX_PER_ENTRY {
        bail!("bad photos");
    }
    list.iter()
        .map(|id| id.as_str().and_then(|id| Uuid::parse_str(id).ok()))
        .collect::<Option<_>>()
        .ok_or_else(|| anyhow!("bad photos"))
}

// Small readers that name the bad field when a value is missing or wrong.

fn text_of<'a>(item: &'a Value, key: &str) -> anyhow::Result<&'a str> {
    item[key].as_str().ok_or_else(|| anyhow!("bad {key}"))
}

fn optional_text(item: &Value, key: &str) -> anyhow::Result<Option<String>> {
    if item[key].is_null() {
        return Ok(None);
    }
    Ok(Some(text_of(item, key)?.to_string()))
}

fn bytes_of(item: &Value, key: &str) -> anyhow::Result<Vec<u8>> {
    BASE64_STANDARD
        .decode(text_of(item, key)?)
        .map_err(|_| anyhow!("bad {key}"))
}

fn list_of<'a>(item: &'a Value, key: &str) -> anyhow::Result<&'a Vec<Value>> {
    item[key].as_array().ok_or_else(|| anyhow!("bad {key}"))
}

fn bool_of(item: &Value, key: &str) -> anyhow::Result<bool> {
    item[key].as_bool().ok_or_else(|| anyhow!("bad {key}"))
}

fn number_of(item: &Value, key: &str, min: u64, max: u64) -> anyhow::Result<u32> {
    item[key]
        .as_u64()
        .filter(|n| (min..=max).contains(n))
        .map(|n| n as u32)
        .ok_or_else(|| anyhow!("bad {key}"))
}

fn id_of(item: &Value) -> anyhow::Result<Uuid> {
    Uuid::parse_str(text_of(item, "id")?).map_err(|_| anyhow!("bad id"))
}

fn date_of(item: &Value, key: &str) -> anyhow::Result<NaiveDate> {
    NaiveDate::parse_from_str(text_of(item, key)?, "%Y-%m-%d")
        .ok()
        // Dates are compared as text in SQL, which needs four-digit years.
        .filter(|date| (0..=9999).contains(&date.year()))
        .ok_or_else(|| anyhow!("bad {key}"))
}

fn time_of(item: &Value, key: &str) -> anyhow::Result<NaiveDateTime> {
    NaiveDateTime::parse_from_str(text_of(item, key)?, TIME_FORMAT)
        .ok()
        .filter(|at| (0..=9999).contains(&at.year()))
        .ok_or_else(|| anyhow!("bad {key}"))
}
