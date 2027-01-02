//! Turning the journal's passcode on, off and over, and deciding when an open
//! journal should lock itself.
//!
//! The functions that take a `Storage` rewrite the whole journal, so they have
//! to be the only ones writing to it: see `Journal::freeze`. They are slow
//! enough to belong on another thread.

use crate::crypto::{JournalKey, Lock};
use crate::storage::Storage;
use age::secrecy::SecretString;
use anyhow::{anyhow, bail};
use chrono::NaiveDate;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

pub(super) fn entry_label(date: NaiveDate) -> String {
    format!("entry:{date}")
}

pub(super) fn photo_label(id: Uuid) -> String {
    format!("photo:{id}")
}

/// Encrypts the journal and returns the key that opens it.
pub fn turn_on(storage: &Storage, passcode: &SecretString) -> anyhow::Result<JournalKey> {
    let key = JournalKey::generate();
    let lock = Lock::new(&key, passcode)?;
    storage.in_transaction(|| {
        if storage.journal_lock()?.is_some() {
            bail!("the journal already has a passcode");
        }
        rewrite(storage, |label, contents| key.seal(label, contents))?;
        storage.set_journal_lock(&lock)
    })?;
    Ok(key)
}

/// Decrypts the journal again. Fingerprint unlock goes with the passcode.
pub fn turn_off(storage: &Storage, passcode: &SecretString) -> anyhow::Result<()> {
    let key = stored_lock(storage)?.open(passcode)?;
    storage.in_transaction(|| {
        rewrite(storage, |label, contents| key.open(label, contents))?;
        storage.clear_journal_lock()
    })
}

/// Replaces the passcode. The journal's key stays the same, and with it
/// fingerprint unlock.
pub fn change(
    storage: &Storage,
    current: &SecretString,
    new: &SecretString,
) -> anyhow::Result<()> {
    let key = stored_lock(storage)?.open(current)?;
    storage.set_journal_lock(&Lock::new(&key, new)?)
}

fn stored_lock(storage: &Storage) -> anyhow::Result<Lock> {
    storage
        .journal_lock()?
        .ok_or_else(|| anyhow!("the journal has no passcode"))
}

fn rewrite(
    storage: &Storage,
    convert: impl Fn(&str, &[u8]) -> anyhow::Result<Vec<u8>>,
) -> anyhow::Result<()> {
    for (date, payload) in storage.journal_rows()? {
        storage.put_journal_row(date, &convert(&entry_label(date), &payload)?)?;
    }
    for (id, _) in storage.photo_ids()? {
        storage.set_photo(id, &convert(&photo_label(id), &storage.photo(id)?)?)?;
    }
    Ok(())
}

/// How long an open journal may sit untouched.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// How long the app may be off screen.
const AWAY: Duration = Duration::from_secs(60);
/// The same, while the app is only hidden by the photo picker it opened.
const PICKING: Duration = Duration::from_secs(10 * 60);

/// Knows how long the user has been gone. Uses the wall clock, because timers
/// stand still while a phone sleeps.
pub struct Watch {
    active_at: SystemTime,
    away_since: Option<SystemTime>,
    picking: bool,
}

impl Watch {
    pub fn new(now: SystemTime) -> Self {
        Self {
            active_at: now,
            away_since: None,
            picking: false,
        }
    }

    /// The user did something.
    pub fn active(&mut self, now: SystemTime) {
        self.active_at = now;
    }

    /// The photo picker is about to cover the app.
    pub fn picking(&mut self) {
        self.picking = true;
    }

    pub fn left(&mut self, now: SystemTime) {
        self.away_since.get_or_insert(now);
    }

    /// The app is back on screen. Ask `expired` first.
    pub fn returned(&mut self, now: SystemTime) {
        *self = Self::new(now);
    }

    /// Whether an open journal should be locked now.
    pub fn expired(&self, now: SystemTime) -> bool {
        // A clock that was set back says nothing about how long it has been.
        let longer = |since: SystemTime, limit| now.duration_since(since).map_or(true, |t| t >= limit);
        match self.away_since {
            Some(since) => longer(since, if self.picking { PICKING } else { AWAY }),
            None => longer(self.active_at, IDLE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Watch;
    use std::time::{Duration, SystemTime};

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + seconds)
    }

    #[test]
    fn locks_after_five_idle_minutes() {
        let mut watch = Watch::new(at(0));
        assert!(!watch.expired(at(299)));
        assert!(watch.expired(at(300)));
        watch.active(at(200));
        assert!(!watch.expired(at(499)));
        assert!(watch.expired(at(500)));
    }

    #[test]
    fn locks_after_a_minute_off_screen() {
        let mut watch = Watch::new(at(0));
        watch.left(at(10));
        // Being told twice does not start the minute again.
        watch.left(at(60));
        assert!(!watch.expired(at(69)));
        assert!(watch.expired(at(70)));
        watch.returned(at(65));
        assert!(!watch.expired(at(300)));
    }

    #[test]
    fn picking_a_photo_gets_more_time_but_only_once() {
        let mut watch = Watch::new(at(0));
        watch.picking();
        watch.left(at(0));
        assert!(!watch.expired(at(599)));
        assert!(watch.expired(at(600)));
        watch.returned(at(400));
        watch.left(at(400));
        assert!(watch.expired(at(460)));
    }

    #[test]
    fn a_clock_set_back_locks() {
        assert!(Watch::new(at(100)).expired(at(50)));
    }
}
