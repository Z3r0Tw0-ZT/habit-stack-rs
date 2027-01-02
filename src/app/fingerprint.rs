//! Fingerprint unlock, which only exists on Android.
//!
//! The phone seals the journal's key with one of its own, and uses that key
//! only after seeing a fingerprint it knows. So the fingerprint really opens
//! the journal, rather than just answering yes or no.

/// What came of a request, delivered through `on_journal_fingerprint_done`.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub enum Outcome {
    /// The journal's key, sealed. To be stored.
    Sealed(Vec<u8>),
    /// The journal's key.
    Opened(Vec<u8>),
    /// The phone has thrown its own key away, which it does when a fingerprint
    /// is added. Whatever it sealed can never be opened again.
    Gone,
    /// Cancelled, if there is nothing to say about it.
    Failed(String),
}

#[cfg(target_os = "android")]
pub use crate::android_jni::{
    fingerprint_available as is_available, fingerprint_forget as forget,
    fingerprint_open as open, fingerprint_seal as seal, take_fingerprint_outcome as take_outcome,
};

#[cfg(not(target_os = "android"))]
mod none {
    use super::Outcome;

    pub fn is_available() -> bool {
        false
    }
    pub fn seal(_key: &[u8]) -> anyhow::Result<()> {
        anyhow::bail!("there is no fingerprint reader")
    }
    pub fn open(_sealed_key: &[u8]) -> anyhow::Result<()> {
        anyhow::bail!("there is no fingerprint reader")
    }
    pub fn forget() {}
    pub fn take_outcome() -> Option<Outcome> {
        None
    }
}

#[cfg(not(target_os = "android"))]
pub use none::{forget, is_available, open, seal, take_outcome};
